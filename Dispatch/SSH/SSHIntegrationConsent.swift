import AppKit
import DispatchCore

/// The permission store owns prompt deduplication and persistence. Only Save or
/// Connect commits the draft; closing the sheet never implies an installation grant.
@MainActor
enum SSHIntegrationConsent {
    static func presentHooks(_ agent: HostHookAgent, scope: HostIntegrationScope) async -> Bool? {
        guard !Task.isCancelled, let window = NSApp.keyWindow?.sheetParent ?? NSApp.keyWindow ?? NSApp.mainWindow else { return nil }
        let alert = NSAlert()
        alert.messageText = "Set up \(agent.rawValue) Chat on \(scope.destination)?"
        alert.informativeText = "\(agent.rawValue) is installed. Dispatch can add its Chat hooks to this remote account’s agent configuration before it starts. Your choice is remembered for this agent and SSH configuration."
        alert.addButton(withTitle: "Install hooks")
        alert.addButton(withTitle: "Don’t install")
        alert.addButton(withTitle: "Cancel")
        let response = await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                alert.beginSheetModal(for: window) { continuation.resume(returning: $0) }
                if Task.isCancelled { window.endSheet(alert.window, returnCode: .cancel) }
            }
        } onCancel: {
            Task { @MainActor in window.endSheet(alert.window, returnCode: .cancel) }
        }
        guard !Task.isCancelled else { return nil }
        switch response {
        case .alertFirstButtonReturn: return true
        case .alertSecondButtonReturn: return false
        default: return nil
        }
    }

    struct ConnectionState: Equatable {
        var grants: [HostGrant] = []
        var requirements: Set<HostIntegrationFeature> = []
        var status: String {
            grants.first.map { "Connected · helper running · \($0.selectedFeatures.count) features on" }
                ?? "Disconnected · remembered for this SSH config"
        }
    }

    static func present(_ scope: HostIntegrationScope, current: HostGrant? = nil,
                        agents: [HostHookAgent: Bool] = [:],
                        window requestedWindow: NSWindow? = nil,
                        status: String? = nil, reconnect: (() -> Void)? = nil,
                        reconnectRequirements: Set<HostIntegrationFeature> = [],
                        activeGrants: [HostGrant]? = nil,
                        connectionState: (() -> ConnectionState)? = nil) async -> HostIntegrationSelection? {
        let candidate = requestedWindow ?? NSApp.keyWindow?.sheetParent ?? NSApp.keyWindow ?? NSApp.mainWindow
        // A window put away (ordered out or closed) gets no sheet: attaching one would bring it back on screen.
        guard !Task.isCancelled, let window = candidate, window.isVisible || window.isMiniaturized else { return nil }
        let sheet = ConsentSheet(scope: scope, current: current, agents: agents, status: status, allowsReconnect: reconnect != nil, reconnectRequirements: reconnectRequirements, activeGrants: activeGrants, connectionState: connectionState)
        let closing = NotificationCenter.default.addObserver(forName: NSWindow.willCloseNotification, object: window, queue: .main) { [weak sheet] _ in
            MainActor.assumeIsolated { sheet?.cancelOperation(nil) }
        }
        defer { NotificationCenter.default.removeObserver(closing) }
        // Sessions and native consumers can change in other tabs while this
        // AppKit sheet is open. Poll only for its lifetime; unchanged snapshots
        // do not update controls. Activation also revalidates synchronously.
        let updates = connectionState.map { _ in Task { @MainActor in
            while !Task.isCancelled {
                sheet.updateConnectionState()
                do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            }
        } }
        defer { updates?.cancel() }
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                window.beginSheet(sheet) { _ in continuation.resume() }
                sheet.makeFirstResponder(sheet.helper)
                if Task.isCancelled { sheet.cancelOperation(nil) }
            }
        } onCancel: {
            Task { @MainActor in sheet.cancelOperation(nil) }
        }
        sheet.orderOut(nil)
        guard !Task.isCancelled else { return nil }
        if sheet.reconnectRequested { reconnect?() }
        return sheet.selection
    }

    // Shared with the other consent sheets in this style (LocalAgentsConsent).
    static var background: NSColor { NSColor(Chrome.window) }
    static var foreground: NSColor { NSColor(Chrome.ink) }
    static var muted: NSColor { Chrome.palette.isDark ? NSColor(srgbRed: 111/255, green: 111/255, blue: 120/255, alpha: 1) : NSColor(Chrome.muted) }
    static var accent: NSColor { NSColor(Chrome.accent) }

    static func font(size: CGFloat, bold: Bool) -> NSFont { AppFont.native(size: size, semibold: bold) }

    static func label(_ text: String, size: CGFloat, bold: Bool = false) -> NSTextField {
        let label = NSTextField(wrappingLabelWithString: text)
        label.font = font(size: size, bold: bold)
        label.textColor = muted
        label.translatesAutoresizingMaskIntoConstraints = false
        return label
    }

    private final class ConsentSheet: NSPanel {
        /// The helper's permissions. Files answers for copying in too, and Agents for Chat and every agent's hooks up
        /// front (Settings › Hosts has them apart). tmux and herdr come with the helper.
        private enum Row: CaseIterable {
            case stats, files, agents, udp

            var title: String {
                switch self {
                case .stats: HostIntegrationDraft.Choice.stats.title
                case .files: HostIntegrationDraft.Choice.files.title
                case .agents: "Agents"
                case .udp: HostIntegrationDraft.Choice.udp.title
                }
            }

            var detail: String {
                switch self {
                case .stats: HostIntegrationDraft.Choice.stats.detail
                case .files: "list, read, copy in and out as you"
                case .agents: "chat and hooks for codex, claude, pi, agy"
                case .udp: HostIntegrationDraft.Choice.udp.detail
                }
            }
        }
        private(set) var selection: HostIntegrationSelection?
        private(set) var reconnectRequested = false
        private(set) var helper: ChoiceButton!
        private var choices: [Row: ChoiceButton] = [:]
        private var draft: HostIntegrationDraft
        private var reconnectButton: NSButton?
        private var defaultsButton: NSButton?
        private var reconnectRequirements: Set<HostIntegrationFeature>
        private var activeGrants: [HostGrant]
        private let connectionState: (() -> ConnectionState)?
        private var lastConnectionState: ConnectionState?
        private var connectionLabel: NSTextField?
        private var liveBadge: NSTextField?

        override var canBecomeKey: Bool { true }

        init(scope: HostIntegrationScope, current: HostGrant?, agents: [HostHookAgent: Bool], status: String?, allowsReconnect: Bool, reconnectRequirements: Set<HostIntegrationFeature>, activeGrants: [HostGrant]?, connectionState: (() -> ConnectionState)?) {
            self.connectionState = connectionState
            self.reconnectRequirements = reconnectRequirements
            self.activeGrants = activeGrants ?? current.map { [$0] } ?? []
            draft = HostIntegrationDraft(current: current, agents: agents)
            super.init(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: false)
            isReleasedWhenClosed = false
            isOpaque = false
            backgroundColor = .clear
            hasShadow = true
            appearance = NSAppearance(named: Chrome.palette.isDark ? .darkAqua : .aqua)
            title = "SSH integration for \(scope.destination)"
            let width: CGFloat = 460, inset: CGFloat = 20, contentWidth = width - inset * 2
            let content = NSView()
            content.wantsLayer = true
            content.layer?.backgroundColor = background.cgColor
            content.layer?.cornerRadius = 10
            content.layer?.borderWidth = 1
            content.layer?.borderColor = NSColor(Chrome.border).cgColor
            content.identifier = NSUserInterfaceItemIdentifier("ssh-integration-options")
            let stack = NSStackView()
            stack.orientation = .vertical
            stack.alignment = .leading
            stack.spacing = 14
            stack.translatesAutoresizingMaskIntoConstraints = false
            stack.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true

            let icon = NSImageView()
            icon.image = NSImage(systemSymbolName: "network", accessibilityDescription: "SSH host")
            icon.contentTintColor = NSColor(srgbRed: 126/255, green: 166/255, blue: 201/255, alpha: 1)
            icon.symbolConfiguration = .init(pointSize: 16, weight: .medium)
            icon.wantsLayer = true
            icon.layer?.backgroundColor = NSColor(calibratedRed: 0.12, green: 0.17, blue: 0.21, alpha: 1).cgColor
            icon.layer?.cornerRadius = 7
            icon.widthAnchor.constraint(equalToConstant: 28).isActive = true
            icon.heightAnchor.constraint(equalToConstant: 28).isActive = true
            // Keep the full account and configuration in the authorization scope.
            let host = scope.destination.split(separator: "@", omittingEmptySubsequences: false).last.map(String.init) ?? scope.destination
            // The account too: grants are per account, so root@web and deploy@web are asked apart.
            let login = scope.account.isEmpty ? host : "\(scope.account)@\(host)"
            let heading = label(current == nil ? "Connect to \(login)" : "Helper on \(login)", size: 13, bold: true)
            heading.textColor = foreground
            heading.maximumNumberOfLines = 2
            heading.lineBreakMode = .byTruncatingMiddle
            heading.toolTip = scope.destination
            let account = label(status ?? "Remembered for this SSH config", size: 11)
            connectionLabel = account
            account.toolTip = "SSH account: \(scope.account)"
            account.maximumNumberOfLines = 2
            let titles = NSStackView(views: [heading, account])
            titles.orientation = .vertical
            titles.alignment = .leading
            titles.spacing = 2
            let live = status?.hasPrefix("Connected") == true || connectionState != nil
            for text in [heading, account] { text.widthAnchor.constraint(equalToConstant: contentWidth - (live ? 88 : 38)).isActive = true }
            let header = NSStackView(views: [icon, titles])
            header.spacing = 10
            header.alignment = .centerY
            if live {
                let badge = label("● live", size: 11)
                liveBadge = badge
                badge.textColor = NSColor(srgbRed: 127/255, green: 211/255, blue: 161/255, alpha: 1)
                badge.setAccessibilityLabel("Helper connected")
                header.addArrangedSubview(badge)
            }
            stack.addArrangedSubview(header)

            let rows = NSStackView()
            rows.orientation = .vertical
            rows.spacing = 0
            rows.wantsLayer = true
            rows.layer?.backgroundColor = NSColor(Chrome.sidebar).cgColor
            rows.layer?.cornerRadius = 8
            rows.layer?.borderWidth = 1
            rows.layer?.borderColor = accent.withAlphaComponent(0.35).cgColor
            helper = ChoiceButton(title: "Upload the Dispatch helper", detail: "to a versioned folder in ~/.dispatch on the host", parent: true)
            let helperPathHelp = "Installed in ~/.dispatch/bin/versions on the SSH host, in a folder named for the helper binary’s SHA-256 hash, which verifies and reuses cached copies; or in its runtime folder ($XDG_RUNTIME_DIR/dispatch) when the home folder cannot run programs."
            helper.toolTip = helperPathHelp
            helper.setAccessibilityHelp(helperPathHelp)
            helper.target = self
            helper.action = #selector(toggleHelper(_:))
            helper.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true
            helper.heightAnchor.constraint(equalToConstant: 76).isActive = true
            rows.addArrangedSubview(helper)
            for row in Row.allCases {
                let button = ChoiceButton(title: row.title, detail: row.detail, last: row == Row.allCases.last)
                button.target = self
                button.action = #selector(toggleFeature(_:))
                button.setAccessibilityIdentifier(Self.identifier(row))
                // Answers that differ in Settings › Hosts (reading without copying in, some agents only) show as a dash.
                button.allowsMixedState = row == .files || row == .agents
                if row == .agents {
                    button.toolTip = "Read these agents’ conversations, send them messages, and install Chat hooks in this account’s Codex, Claude, Pi and Antigravity configuration. Settings › Hosts has Chat and each agent’s hooks apart."
                }
                if row == .files {
                    button.toolTip = "Read this account’s files and Git, and create or replace files you drop or paste. Settings › Hosts can turn copying in off."
                }
                button.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true
                button.heightAnchor.constraint(equalToConstant: 36).isActive = true
                choices[row] = button
                rows.addArrangedSubview(button)
            }
            stack.addArrangedSubview(rows)
            let explanation = label((current == nil ? "Uncheck the helper to connect with plain SSH." :
                "Reductions apply now. Additions apply on your next connection. The helper stays cached when disabled.")
                + " tmux and herdr integration come with the helper."
                + " Agent hooks edit each agent’s configuration in your home folder."
                + " " + HostIntegrationDraft.statsNote, size: 11)
            explanation.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true
            stack.addArrangedSubview(explanation)
            let separator = NSBox()
            separator.boxType = .separator
            separator.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true
            stack.addArrangedSubview(separator)
            let footer = NSStackView()
            footer.spacing = 8
            footer.alignment = .centerY
            footer.widthAnchor.constraint(equalToConstant: contentWidth).isActive = true
            if current != nil {
                let defaults = FooterButton(title: "Use defaults", identifier: "ssh-consent-reset")
                defaultsButton = defaults
                defaults.target = self
                defaults.action = #selector(useDefaults(_:))
                footer.addArrangedSubview(defaults)
            }
            footer.addArrangedSubview(NSView())
            if current == nil {
                let cancel = FooterButton(title: "Don't connect", shortcut: "esc", identifier: "ssh-consent-cancel")
                cancel.target = self
                cancel.action = #selector(cancelOperation(_:))
                cancel.keyEquivalent = "\u{1b}"
                cancel.keyEquivalentModifierMask = []
                footer.addArrangedSubview(cancel)
            } else if allowsReconnect {
                let reconnect = FooterButton(title: "Save & reconnect", identifier: "ssh-consent-reconnect")
                reconnectButton = reconnect
                reconnect.target = self
                reconnect.action = #selector(saveAndReconnect(_:))
                footer.addArrangedSubview(reconnect)
            }
            let save = FooterButton(title: current == nil ? "Connect" : "Save", shortcut: "⏎",
                                    identifier: "ssh-consent-save", primary: true)
            save.target = self
            save.action = #selector(save(_:))
            save.keyEquivalent = "\r"
            save.keyEquivalentModifierMask = []
            footer.addArrangedSubview(save)
            defaultButtonCell = save.cell as? NSButtonCell
            stack.addArrangedSubview(footer)
            refresh()
            content.addSubview(stack)
            NSLayoutConstraint.activate([
                stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: inset),
                stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -inset),
                stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 18),
                stack.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -14)
            ])
            content.frame = NSRect(x: 0, y: 0, width: width, height: ceil(stack.fittingSize.height) + 32)
            contentView = content
            setContentSize(content.frame.size)
        }

        private static func identifier(_ row: Row) -> String {
            switch row {
            case .stats: "ssh-feature-statistics"
            case .files: "ssh-feature-files"
            case .agents: "ssh-feature-agents"
            case .udp: "ssh-feature-udp"
            }
        }
        func updateConnectionState() {
            guard let value = connectionState?(), value != lastConnectionState else { return }
            lastConnectionState = value
            activeGrants = value.grants; reconnectRequirements = value.requirements
            connectionLabel?.stringValue = value.status
            liveBadge?.isHidden = value.grants.isEmpty
            refresh()
        }

        private func refresh() {
            let focusedButton = firstResponder as? NSButton
            let usingDefaults = draft.isDefault
            defaultsButton?.isEnabled = !usingDefaults
            defaultsButton?.toolTip = usingDefaults ? "Already using defaults" : "Select the default features without UDP. Save to apply."
            defaultsButton?.needsDisplay = true
            let needsReconnect = draft.needsReconnect(activeGrants)
            reconnectButton?.isHidden = !needsReconnect
            reconnectButton?.isEnabled = needsReconnect && reconnectRequirements.isSubset(of: draft.features)
            reconnectButton?.toolTip = reconnectButton?.isEnabled == true ? nil :
                "Save these settings for a new SSH connection. Reconnecting existing native sessions requires their helper features."
            helper.state = draft.helper ? .on : .off
            helper.needsDisplay = true
            for (row, button) in choices {
                let on: Bool? = switch row {
                case .stats: draft.checked.contains(.stats)
                case .files: draft.fileAccess
                case .agents: draft.agentAccess
                case .udp: draft.checked.contains(.udp)
                }
                button.state = on.map { $0 ? .on : .off } ?? .mixed
                button.isEnabled = draft.helper
                button.needsDisplay = true
            }
            if let focusedButton, focusedButton.isHiddenOrHasHiddenAncestor || !focusedButton.isEnabled { makeFirstResponder(helper) }
        }

        @objc private func toggleHelper(_ sender: NSButton) {
            draft.toggleHelper()
            refresh()
        }

        @objc private func toggleFeature(_ sender: NSButton) {
            guard let row = choices.first(where: { $0.value === sender })?.key else { return }
            switch row {
            case .stats: draft.toggle(.stats)
            case .files: draft.toggleFileAccess()
            case .agents: draft.toggleAgentAccess()
            case .udp: draft.toggle(.udp)
            }
            refresh()
        }

        @objc private func useDefaults(_ sender: Any?) {
            draft.useDefaults()
            refresh()
        }

        @objc private func save(_ sender: Any?) {
            guard let parent = sheetParent else { return }
            selection = draft.selection
            parent.endSheet(self)
        }

        @objc private func saveAndReconnect(_ sender: Any?) {
            updateConnectionState()
            guard reconnectButton?.isHidden == false, reconnectButton?.isEnabled == true else { return }
            reconnectRequested = true
            save(sender)
        }

        override func cancelOperation(_ sender: Any?) {
            guard let parent = sheetParent else { return }
            selection = nil
            parent.endSheet(self, returnCode: .cancel)
        }

        /// When the sheet first took the keyboard (seconds since boot, as event timestamps).
        private var appeared: TimeInterval?
        override func becomeKey() {
            super.becomeKey()
            if appeared == nil { appeared = ProcessInfo.processInfo.systemUptime }
        }

        /// Whether a Return is the user's answer to the sheet: pressed once it showed and was seen a moment, not one typed
        /// with the `ssh` line (`ssh host⏎⏎`) or held down, which would otherwise accept the default grant.
        static func takesReturn(at timestamp: TimeInterval, appeared: TimeInterval?, repeated: Bool) -> Bool {
            guard let appeared, !repeated else { return false }
            return timestamp >= appeared + returnDelay
        }
        static let returnDelay: TimeInterval = 0.3

        override func performKeyEquivalent(with event: NSEvent) -> Bool {
            if [36, 76, 53].contains(event.keyCode),
               !event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty { return true }
            if event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty {
                if event.keyCode == 36 || event.keyCode == 76 {
                    if Self.takesReturn(at: event.timestamp, appeared: appeared, repeated: event.isARepeat) { save(nil) }
                    return true
                }
                if event.keyCode == 53 { cancelOperation(nil); return true }
            }
            return super.performKeyEquivalent(with: event)
        }

        override func keyDown(with event: NSEvent) {
            guard event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty else {
                if [36, 76, 53].contains(event.keyCode) { return }
                super.keyDown(with: event)
                return
            }
            if event.keyCode == 36 || event.keyCode == 76 {
                if Self.takesReturn(at: event.timestamp, appeared: appeared, repeated: event.isARepeat) { save(nil) }
            }
            else if event.keyCode == 53 { cancelOperation(nil) }
            else { super.keyDown(with: event) }
        }
    }

    final class FooterButton: NSButton {
        private let shortcut: String?
        private let primary: Bool
        init(title: String, shortcut: String? = nil, identifier: String, primary: Bool = false) {
            self.primary = primary
            self.shortcut = shortcut
            super.init(frame: .zero)
            self.title = title
            isBordered = false
            setButtonType(.momentaryPushIn)
            setAccessibilityLabel(title)
            setAccessibilityIdentifier(identifier)
            translatesAutoresizingMaskIntoConstraints = false
            widthAnchor.constraint(equalToConstant: ceil((title as NSString).size(withAttributes: [.font: AppFont.native(size: 12)]).width) + 24 + (shortcut == nil ? 0 : 26)).isActive = true
            heightAnchor.constraint(equalToConstant: 28).isActive = true
        }
        required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
        override func draw(_ dirtyRect: NSRect) {
            NSGraphicsContext.saveGraphicsState()
            defer { NSGraphicsContext.restoreGraphicsState() }
            NSGraphicsContext.current?.cgContext.setAlpha(isEnabled ? 1 : 0.4)
            let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 6, yRadius: 6)
            (primary ? accent : NSColor(Chrome.palette.control)).setFill(); path.fill()
            NSColor(Chrome.palette.controlBorder).setStroke(); path.stroke()
            let text = title as NSString
            let attributes: [NSAttributedString.Key: Any] = [.font: AppFont.native(size: 12), .foregroundColor: primary ? background : foreground]
            let height = text.size(withAttributes: attributes).height
            text.draw(at: NSPoint(x: 12, y: bounds.midY - height / 2), withAttributes: attributes)
            if let shortcut {
                (shortcut as NSString).draw(at: NSPoint(x: bounds.maxX - 32, y: bounds.midY - height / 2),
                    withAttributes: [.font: NSFont.monospacedSystemFont(ofSize: 11, weight: .regular), .foregroundColor: primary ? background.withAlphaComponent(0.7) : muted])
            }
        }
    }

    /// Real AppKit buttons provide keyboard and accessibility activation. The
    /// whole row is clickable, including its explanatory text. A parent row's `note` is its third line; a `radio`
    /// row is one of several answers.
    final class ChoiceButton: NSButton {
        private let detail: String
        private let parent: Bool
        private let last: Bool
        private let note: String?
        private let radio: Bool
        private var hovered = false
        private var tracking: NSTrackingArea?

        init(title: String, detail: String, parent: Bool = false, last: Bool = false,
             note: String? = "uses SSH unless UDP is selected · stores files in ~/.dispatch", radio: Bool = false) {
            self.detail = detail
            self.parent = parent
            self.last = last
            self.note = note
            self.radio = radio
            super.init(frame: .zero)
            self.title = title
            isBordered = false
            setButtonType(.switch)
            // The row draws its own focus outline; the native switch ring is
            // positioned at the cell's checkbox, outside our custom checkbox.
            focusRingType = .none
            setAccessibilityLabel(title)
            setAccessibilityHelp(detail)
            translatesAutoresizingMaskIntoConstraints = false
        }
        required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
        override var acceptsFirstResponder: Bool { isEnabled }
        override func becomeFirstResponder() -> Bool { needsDisplay = true; return true }
        override func resignFirstResponder() -> Bool { needsDisplay = true; return true }
        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            if let tracking { removeTrackingArea(tracking) }
            let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .mouseEnteredAndExited, .inVisibleRect], owner: self)
            addTrackingArea(area)
            tracking = area
        }
        override func mouseEntered(with event: NSEvent) { hovered = true; needsDisplay = true }
        override func mouseExited(with event: NSEvent) { hovered = false; needsDisplay = true }
        override func keyDown(with event: NSEvent) {
            if event.keyCode == 49 {
                guard event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty else { return }
                performClick(nil)
            }
            else { super.keyDown(with: event) }
        }
        override func draw(_ dirtyRect: NSRect) {
            let enabled: CGFloat = isEnabled ? 1 : 0.35
            if parent || (hovered && isEnabled) {
                (parent ? accent.withAlphaComponent(state == .on ? 0.08 : 0.02) : foreground.withAlphaComponent(0.03)).setFill()
                bounds.fill()
            }
            if parent {
                // A parent row's separator; the last of a set of answers (radio) has none. Neither hangs on a tree.
                if !(radio && last) {
                    accent.withAlphaComponent(0.25).setStroke()
                    let line = NSBezierPath()
                    line.move(to: NSPoint(x: 0, y: bounds.maxY - 0.5)); line.line(to: NSPoint(x: bounds.width, y: bounds.maxY - 0.5)); line.stroke()
                }
            } else {
                accent.withAlphaComponent(0.35 * enabled).setStroke()
                let tree = NSBezierPath()
                tree.lineWidth = 1.5
                tree.move(to: NSPoint(x: 28, y: 0))
                tree.line(to: NSPoint(x: 28, y: last ? bounds.midY : bounds.maxY))
                tree.move(to: NSPoint(x: 28, y: bounds.midY)); tree.line(to: NSPoint(x: 39, y: bounds.midY))
                tree.stroke()
            }
            let box = NSRect(x: parent ? 22 : 52, y: bounds.midY - 8, width: 16, height: 16)
            let path = radio ? NSBezierPath(ovalIn: box) : NSBezierPath(roundedRect: box, xRadius: 4, yRadius: 4)
            if state == .on && radio {
                accent.withAlphaComponent(enabled).setFill(); path.fill()
                background.withAlphaComponent(enabled).setFill()
                NSBezierPath(ovalIn: box.insetBy(dx: 5, dy: 5)).fill()
            } else if state != .off {
                accent.withAlphaComponent(enabled).setFill(); path.fill()
                background.withAlphaComponent(enabled).setStroke()
                let check = NSBezierPath()
                check.lineWidth = 1.8
                check.lineCapStyle = .round
                if state == .mixed {
                    check.move(to: NSPoint(x: box.minX + 4.5, y: box.midY))
                    check.line(to: NSPoint(x: box.maxX - 4.5, y: box.midY))
                } else {
                    check.move(to: NSPoint(x: box.minX + 4, y: box.minY + 8))
                    check.line(to: NSPoint(x: box.minX + 7, y: box.minY + 11))
                    check.line(to: NSPoint(x: box.minX + 12, y: box.minY + 5))
                }
                check.stroke()
            } else {
                foreground.withAlphaComponent(0.25 * enabled).setStroke(); path.lineWidth = 1.5; path.stroke()
            }
            let x: CGFloat = parent ? 50 : 80
            let nameAttributes: [NSAttributedString.Key: Any] = [.font: SSHIntegrationConsent.font(size: 12.5, bold: parent),
                .foregroundColor: (state == .off ? NSColor(Chrome.muted) : foreground).withAlphaComponent(enabled)]
            let detailAttributes: [NSAttributedString.Key: Any] = [.font: SSHIntegrationConsent.font(size: 11, bold: false), .foregroundColor: muted.withAlphaComponent(enabled)]
            let nameHeight = (title as NSString).size(withAttributes: nameAttributes).height
            let top: CGFloat = parent ? (note == nil ? -18 : -27) : -nameHeight / 2
            (title as NSString).draw(at: NSPoint(x: x, y: bounds.midY + top), withAttributes: nameAttributes)
            if parent {
                (detail as NSString).draw(at: NSPoint(x: x, y: bounds.midY + (note == nil ? 1 : -9)), withAttributes: detailAttributes)
                if let note { (note as NSString).draw(at: NSPoint(x: x, y: bounds.midY + 7), withAttributes: detailAttributes) }
            } else {
                let size = (detail as NSString).size(withAttributes: detailAttributes)
                (detail as NSString).draw(at: NSPoint(x: bounds.maxX - 14 - size.width, y: bounds.midY - size.height / 2), withAttributes: detailAttributes)
            }
            if window?.firstResponder === self {
                accent.withAlphaComponent(0.7).setStroke()
                NSBezierPath(roundedRect: bounds.insetBy(dx: 2, dy: 2), xRadius: 5, yRadius: 5).stroke()
            }
        }
    }
}
