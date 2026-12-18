import DispatchCore
import DispatchWire
import Dictation
import SwiftUI
import CoreText

/// Compact settings grouped into General (text, terminals, and Dispatch itself: updates, import and export,
/// experiments and troubleshooting), Theme, Features, Keyboard and Hosts.
struct SettingsView: View {
    // Keep the controls stable while the user adjusts content typography: half a point under the app's default, so
    // most of its text (the body role, 12 points) stays above macOS's small controls beside it.
    private let typography = SettingsView.typography
    static let typography = AppTypography(contentSize: 13.5)
    let store: SettingsStore
    let workspace: Workspace
    var updater: AppUpdater? = nil
    var diagnostics: ChatViewportTrace = .shared
    var sshPermissions: SSHIntegrationPermissions = TerminalRuntime.shared.ssh.permissions
    var hasActiveSSHConnections: () -> Bool = { TerminalRuntime.shared.hasActiveSSHConnections }
    var resetSSHState: () async throws -> Void = { try await TerminalRuntime.shared.resetSSHState() }
    var fitInitialHeight: ((CGFloat) -> Void)?
    @State private var confirmingSSHReset = false
    @State private var confirmingReset = false
    @State private var confirmingRestore = false
    /// Search: what is typed in the title bar's field; while not empty, the page lists the settings that match.
    @State private var query = ""
    @State private var resettingSSH = false
    /// Multiplexers whose terminal-started sessions can open as spaces, by the helper's name
    /// (the legacy route's fixed pair until its removal).
    private var multiplexers: [String] {
        Self.multiplexers(local: TerminalRuntime.shared.helpers[.local].map { $0.multiplexers.filter(\.external).map(\.name) })
    }
    /// Tmux and herdr always, as in 0.1.9: the switch also decides for the hosts' sessions, whatever this Mac has
    /// installed. `local`: those this Mac's helper names (nil: no helper yet); another it names comes after.
    static func multiplexers(local: [String]?) -> [String] {
        let known = ["tmux", "herdr"]
        return known + (local ?? []).filter { !known.contains($0) }
    }
    @State private var draft = Preferences()
    @State private var error: String?
    @State private var keyError: String?
    @State private var loaded = false
    @State private var fittedInitialHeight = false
    @State private var selectedTab = SettingsTab.general
    @State private var schemes = ColorSchemes()
    @State private var fonts: [String] = []
    @State private var agentsExpanded = false
    @State private var filesOptionsExpanded = false
    @State private var multiplexersExpanded = false
    @State private var remoteHelperExpanded = false
    @State private var dictationExpanded = false
    @State private var appearanceExpanded = false
    /// The side Theme's gallery shows while the app follows the system, once the switch is used; nil, the system's.
    @State private var schemeSideLight: Bool?
    @State private var tabsAndSpacesExpanded = false
    /// Startup command as typed, saved on Return, on leaving the field and when Settings goes away.
    @State private var startupDraft: String?
    /// The text field being typed in, whose text is saved once it loses focus.
    private enum TypedField: Hashable { case startup, shell, search }
    @FocusState private var typing: TypedField?
    @State private var fontExpanded = false
    @State private var sizeExpanded = false
    @State private var notificationsExpanded = false
    @State private var securityExpanded = false
    @State private var importExportExpanded = false
    @State private var experimentsExpanded = false
    /// A row to bring into view once its page shows (`SettingsAnchor`): one Search or another page opened a fold for.
    @State private var scrollTarget: SettingsAnchor?
    @State private var safetyExpanded = false
    /// /etc/shells, read when Settings opens.
    @State private var shells: [String] = []
    /// Custom… chosen in Shell: the command being typed, saved like the startup command.
    @State private var customShell: String?

    private var accent: Color { Chrome.accent }
    private var pickerWidth: CGFloat { typography.expanded(200) }
    /// A slider's value beside it, the same in every slider row so the sliders line up.
    private var sliderValueWidth: CGFloat { typography.expanded(60) }

    /// Families the menu never lists: Latin Modern Mono Light ships only as Latin Modern Mono's bold
    /// (ChatFont.boldPostScriptName).
    static let hiddenFontFamilies: Set<String> = ["Andale Mono", "Courier New", "Latin Modern Mono Light"]

    /// More bundled coding fonts, listed under a separator after the main list (the default, Dispatch's own fonts and
    /// the installed ones). Commit Mono and Rec Mono don't mark themselves monospaced, so they are listed by name.
    static let moreBundledFontFamilies = TerminalFontCatalog.bundled.filter(\.listedExplicitly).map(\.family)

    static var moreFontFamilies: [String] {
        AppFont.register()
        return moreBundledFontFamilies.filter { NSFontManager.shared.availableMembers(ofFontFamily: $0) != nil }
    }

    /// The terminal font menu: the default (Source Code Pro) first, then the monospaced fonts installed on this Mac, a
    /// separator, and the rest of Dispatch's own fonts, each part by name.
    static var fontMenuChoices: [String] {
        let all = monospacedFontFamilies, lead = all.first.map { [$0] } ?? []
        let installed = all.dropFirst().filter { !AppFont.bundledFamilies.contains($0) }
        let own = (all.dropFirst().filter(AppFont.bundledFamilies.contains) + moreFontFamilies)
            .sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        return lead + installed + [SettingsDropdown.separator] + own
    }

    /// Every terminal font Settings offers, for the importers.
    static var terminalFontFamilies: [String] { monospacedFontFamilies + moreFontFamilies }

    static var monospacedFontFamilies: [String] {
        AppFont.register()
        // Inspect font metadata first. Constructing an NSFont for every installed
        // family loads proportional fonts that this picker will never display.
        let collection = CTFontCollectionCreateFromAvailableFonts(nil)
        let descriptors = CTFontCollectionCreateMatchingFontDescriptors(collection) as? [CTFontDescriptor] ?? []
        let candidates = Set(descriptors.compactMap { descriptor -> String? in
            guard let traits = CTFontDescriptorCopyAttribute(descriptor, kCTFontTraitsAttribute) as? [CFString: Any],
                  let symbolic = traits[kCTFontSymbolicTrait] as? UInt32,
                  CTFontSymbolicTraits(rawValue: symbolic).contains(.traitMonoSpace) else { return nil }
            return CTFontDescriptorCopyAttribute(descriptor, kCTFontFamilyNameAttribute) as? String
        })
        // The default font leads; the rest follow alphabetically.
        let lead = Preferences().fontFamily
        return candidates.filter { family in
            guard !hiddenFontFamilies.contains(family), !moreBundledFontFamilies.contains(family) else { return false }
            // Preserve the existing regular-face check for mixed-pitch families.
            guard let font = NSFontManager.shared.font(withFamily: family, traits: [], weight: 5, size: 13) else { return false }
            return font.isFixedPitch || font.fontDescriptor.symbolicTraits.contains(.monoSpace)
        }.sorted { a, b in
            if a == lead || b == lead { return a == lead }
            return a.localizedStandardCompare(b) == .orderedAscending
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            // Nautical's settings are the ship's bridge.
            Text(SidebarThemeStore.shared.current == .nautical ? "Bridge" : "Settings")
                .font(typography, .title)
                .foregroundStyle(Chrome.muted)
                .frame(maxWidth: .infinity).frame(minHeight: typography.expanded(38))
                .overlay(alignment: .trailing) { searchField.padding(.trailing, 12) }
                .background(Chrome.sidebar)
                .overlay(alignment: .bottom) { separator }
            HStack(spacing: 2) {
                ForEach(Array(SettingsTab.allCases.enumerated()), id: \.element) { index, tab in
                    Button { selectedTab = tab; query = "" } label: {
                        Text(tab.rawValue).font(typography, .label)
                            .foregroundStyle(selectedTab == tab ? SettingsControlStyle.selectedText : Chrome.muted)
                            .padding(.horizontal, 14).padding(.vertical, 5)
                            .background(selectedTab == tab ? Chrome.palette.control : .clear,
                                        in: RoundedRectangle(cornerRadius: 5))
                    }.buttonStyle(.plain)
                        // ⌘1 to ⌘5, in the order shown, as in System Settings' and Xcode's windows.
                        .keyboardShortcut(KeyEquivalent(Character(String(index + 1))), modifiers: .command)
                        .help("\(tab.rawValue) (⌘\(index + 1))")
                        .accessibilityAddTraits(selectedTab == tab ? .isSelected : [])
                }
            }.padding(.top, 12).padding(.bottom, 14)
                .accessibilityIdentifier("settings-tabs")
            settingsPage {
                if !query.trimmingCharacters(in: .whitespaces).isEmpty { searchResults } else {
                switch selectedTab {
                case .general: generalSettings
                case .theme: themeSettings
                case .keyboard: keySettings
                case .features: featureSettings
                case .hosts: hostSettings
                }
                }
            }.id(query.isEmpty ? selectedTab.rawValue : "search")
            .padding(.horizontal, 12)
            HStack {
                Spacer()
                // Every page's settings at once, so it sits under the pages, named for that, and asks first.
                Button("Restore All Defaults…") { confirmingRestore = true }
                    .buttonStyle(.plain)
                    .font(typography, .body)
                    .foregroundStyle(SettingsControlStyle.detail)
                    .padding(.vertical, 4)
                    .accessibilityIdentifier("settings-restore-defaults")
                    .help("Every setting on every page, after asking")
            }.padding(.horizontal, 22).padding(.vertical, 12)
            if let error {
                separator
                Text(error).font(typography, .body).foregroundStyle(.red)
                    .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).padding(12)
            }
        }
        .frame(minWidth: min(900, typography.expanded(560)), maxWidth: min(900, typography.expanded(560)), minHeight: 440)
        .background(Chrome.window)
        .foregroundStyle(Chrome.ink)
        .font(typography.font(.content))
        .environment(\.appTypography, typography)
        .controlSize(.small)
        .tint(accent)
        .preferredColorScheme(Chrome.colorScheme)
        .accessibilityIdentifier("settings-sheet")
        .alert("Restore all settings to their defaults?", isPresented: $confirmingRestore) {
            Button("Cancel", role: .cancel) {}
            Button("Restore Defaults", role: .destructive) { restoreDefaults() }
        } message: {
            Text(Self.restoreDefaultsMessage)
        }
        .alert("Reset Dispatch on this Mac?", isPresented: $confirmingReset) {
            Button("Cancel", role: .cancel) {}
            Button("Reset", role: .destructive) { resetDispatch() }
        } message: {
            Text(Self.resetMessage)
        }
        .alert("Forget all SSH hosts?", isPresented: $confirmingSSHReset) {
            Button("Cancel", role: .cancel) {}
            Button("Forget All", role: .destructive) { resetHosts() }
        } message: {
            Text(hostsResetMessage)
        }
        .ignoresSafeArea()
        .onAppear {
            guard !loaded else { return }
            draft = store.values
            error = store.error
            fonts = Self.fontMenuChoices
            shells = Self.listedShells
            schemes = ColorSchemes(directory: System.resources.appendingPathComponent("ghostty/themes"))
            loaded = true
        }
        // A page another place asked for (SettingsNavigation): the Hosts row it names opens there.
        .onChange(of: SettingsNavigation.shared.page, initial: true) { _, page in
            guard let page else { return }
            selectedTab = page
            SettingsNavigation.shared.page = nil
        }
        .onChange(of: SidebarThemeStore.shared.nauticalUnlocked) { _, unlocked in
            if unlocked { draft.appTheme = .nautical }
        }
        // A new theme, here or from elsewhere, opens the gallery on the side in use.
        .onChange(of: draft.appTheme) { _, _ in schemeSideLight = nil }
        // What is typed in a field is saved once it loses focus, or Settings closes or goes to the background.
        .onChange(of: typing) { previous, _ in
            if previous == .startup { commitStartup() }
            if previous == .shell { commitShell() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification)) { _ in
            commitStartup(); commitShell()
        }
        .onChange(of: draft.colorVision) { _, vision in
            if loaded { conformSchemes(to: vision) }
        }
        .onChange(of: draft) { _, _ in
            guard loaded, draft != store.values else { return }
            save()
        }
        .onChange(of: store.values) { _, values in
            // The retained settings window also sees changes from the sidebar.
            // A failed save leaves the store unchanged and preserves its draft.
            draft = values
            error = store.error
        }
        .onPreferenceChange(SettingsPageHeights.self) { heights in
            // Open tall enough for the whole first page where the screen allows.
            guard !fittedInitialHeight, let fitInitialHeight,
                  let page = heights["page"], let viewport = heights["viewport"], page > 0, viewport > 0 else { return }
            fittedInitialHeight = true
            fitInitialHeight(page + 16 - viewport)
        }
    }

    enum SettingsTab: String, CaseIterable {
        case general = "General"
        case theme = "Theme"
        case features = "Features"
        case keyboard = "Keyboard"
        case hosts = "Hosts"
    }

    /// Rows a fold opened from elsewhere scrolls to: General's last card sits below the first screen.
    enum SettingsAnchor: Hashable { case importExport, experiments }

    private func settingsPage<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        let page = content()
        return ScrollViewReader { proxy in
            ScrollView {
                VStack(spacing: 0) { page }
                    .padding(.horizontal, 10).padding(.bottom, 16)
                    .background(GeometryReader { proxy in
                        Color.clear.preference(key: SettingsPageHeights.self, value: ["page": proxy.size.height])
                    })
            }
            // Once the page holding it has laid out with its fold open.
            .task(id: scrollTarget) {
                guard let target = scrollTarget else { return }
                await Task.yield()
                proxy.scrollTo(target, anchor: .top)
                scrollTarget = nil
            }
        }
        // Where a PinnedHeader measures how far it has scrolled above the top.
        .coordinateSpace(name: PinnedHeader<EmptyView, EmptyView>.space)
        .background(GeometryReader { proxy in
            Color.clear.preference(key: SettingsPageHeights.self, value: ["viewport": proxy.size.height])
        })
    }

    /// Text; then the terminals: what survives a relaunch and what new tabs start, how tabs and spaces are listed, and
    /// what programs in them may do, folded under their options buttons; then Dispatch itself: its version with
    /// automatic updates, import and export, and experiments and troubleshooting, folded. Every row applies
    /// immediately. Colors and the window's look are under Theme; whole features, notifications included, are under
    /// Features.
    private var generalSettings: some View {
        VStack(spacing: 8) {
            settingsGroup("Text") {
                fontRow
                sizeRow
                // The shape, and whether it blinks as a checked item below the shapes.
                row("Cursor", detail: draft.cursorBlink ? "blinking" : "steady") {
                    dropdown("Cursor", selection: Binding(get: { draft.cursor.title }, set: { title in
                        if title == Self.blinkingCursor { draft.cursorBlink.toggle() }
                        else if let cursor = TerminalCursor.allCases.first(where: { $0.title == title }) { draft.cursor = cursor }
                    }), choices: TerminalCursor.allCases.map(\.title) + [SettingsDropdown.separator, Self.blinkingCursor],
                             checked: draft.cursorBlink ? [Self.blinkingCursor] : [])
                        .help("Programs can still choose their own cursor")
                }
            }
            settingsGroup("Terminal") {
                tabsAndSpacesOptions
                securityOptions
            }
            dispatchCard
        }
    }

    /// General's last card, Dispatch itself. Where the app has an updater, its title is the version with the update's
    /// state and action (`SettingsUpdateHeader`) and Automatic updates is its first row; else it is titled Dispatch.
    /// Then Import & export and Experiments & troubleshooting, folded.
    private var dispatchCard: some View {
        SettingsGroup {
            if let updater { SettingsUpdateHeader(updater: updater) } else { SettingsGroupTitle(title: "Dispatch") }
        } content: {
            if updater != nil {
                row("Automatic updates", detail: "checks daily, asks before restarting", privacy: SettingsUpdateHeader.privacy) {
                    settingToggle("Automatic updates", isOn: Binding(get: { draft.automaticUpdates == true },
                                                                     set: { draft.automaticUpdates = $0 }))
                        .accessibilityIdentifier("settings-automatic-updates")
                }
            }
            importExportOptions
            experimentsOptions
        }
    }

    /// Bringing settings and color schemes in from Dispatch's export and other terminals, and exporting them, folded;
    /// its title opens it too. Nothing here is a setting, so its button counts none.
    @ViewBuilder private var importExportOptions: some View {
        let fold = Fold(title: "Import & export", changed: 0, isExpanded: $importExportExpanded)
        row("Import & export", detail: "from Terminal, iTerm2, Ghostty or another Mac · export to a folder") {
            foldButton(fold, card: "Import & export")
        }
            .contentShape(Rectangle()).onTapGesture { toggle(fold) }
            .id(SettingsAnchor.importExport)
            .accessibilityIdentifier("settings-import-export")
        if importExportExpanded {
            foldedOptions { SettingsImportExport(draft: $draft, schemesChanged: reloadSchemes) }
        }
    }

    /// Features that are off by default while they prove themselves, then troubleshooting: why SSH integration fell
    /// back to a plain shell, the app's anonymous diagnostics, and Reset, last. Folded; its title opens it too. The
    /// detail names what is on, or what is inside while nothing is, and SSH fallbacks once there are some.
    @ViewBuilder private var experimentsOptions: some View {
        let fold = Fold(title: "Experiments & troubleshooting", changed: changed { [$0.outputWindow, $0.modelTracks, $0.enableDiagnostics] },
                        isExpanded: $experimentsExpanded)
        let setup = SSHSetupLog.shared
        let fallbacks = setup.fallbacks.values.reduce(0, +)
        let on = [draft.outputWindow ? "slow connection mode" : nil, draft.modelTracks ? "model sliders" : nil,
                  draft.enableDiagnostics ? "diagnostics" : nil].compactMap { $0 }
        let state = on.isEmpty ? "slow connection mode, model sliders, diagnostics, reset" : on.joined(separator: ", ") + " on"
        row("Experiments & troubleshooting",
            detail: state + (fallbacks > 0 ? " · \(fallbacks) SSH fallback\(fallbacks == 1 ? "" : "s")" : "")) {
            foldButton(fold, card: "Experiments & troubleshooting")
        }
            .contentShape(Rectangle()).onTapGesture { toggle(fold) }
            .id(SettingsAnchor.experiments)
            .accessibilityIdentifier("settings-experiments")
        if experimentsExpanded {
            foldedOptions {
                cardOption("Slow connection mode", detail: "keeps typing and Chat responsive while a tab floods · applies at once", detailBelow: true,
                           info: "When a tab prints flat out and its newest screen has not reached Dispatch for longer than a round trip, the printing program pauses until it has, so the connection carries your keystrokes, Ctrl-C and Chat replies instead of more output. Nothing is lost (a tmux tab is redrawn from tmux when it continues), and that tab may look choppier on a slow connection. On a fast connection you will notice no difference. Applies at once to this Mac's tabs and to hosts that run the helper.") {
                    settingToggle("Slow connection mode", isOn: $draft.outputWindow)
                        .accessibilityIdentifier("settings-output-window")
                        .help("Off: programs print as fast as they like and Dispatch shows the newest screen. On: a program waits while its screen is still on the way.")
                }
                cardOption("Model sliders", detail: "Chat's model and effort as two sliders, when an agent's models allow it · Claude and Codex",
                           detailBelow: true) {
                    settingToggle("Model sliders", isOn: $draft.modelTracks)
                        .accessibilityIdentifier("settings-model-tracks")
                        .help("Off: Chat's model picker is two lists. On: two sliders, which apply when the picker closes.")
                }
                // Troubleshooting, apart from the experiments above.
                separator.padding(.vertical, 4)
                if fallbacks > 0 {
                    // Why SSH integration fell back to a plain shell since Dispatch started; the system log has each one.
                    cardOption("SSH integration fallbacks", detail: setup.fallbacks.sorted { $0.value > $1.value || ($0.value == $1.value && $0.key < $1.key) }
                        .map { "\($0.key) ×\($0.value)" }.joined(separator: " · "), detailBelow: true) {
                        Text(verbatim: "\(fallbacks)").foregroundStyle(Chrome.muted)
                    }
                    .accessibilityIdentifier("settings-ssh-fallbacks")
                }
                cardOption("Diagnostics", detail: "anonymous app diagnostics saved on this Mac", detailBelow: true,
                           privacy: "Stays on this Mac; nothing is sent anywhere.") {
                    settingToggle("Enable diagnostics", isOn: $draft.enableDiagnostics)
                        .accessibilityIdentifier("enable-diagnostics")
                        .help("No host details, personal information, or conversation content.")
                }
                if store.values.enableDiagnostics {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(diagnostics.directory.path)
                            .font(typography.code(.body))
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("diagnostics-log-path")
                        Button("Copy path") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(diagnostics.directory.path, forType: .string)
                        }.accessibilityIdentifier("diagnostics-copy-path")
                        if let error = diagnostics.error {
                            Text(error).font(typography, .body).foregroundStyle(.red)
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
                }
                // Last: the one destructive action here.
                cardOption("Reset Dispatch", detail: "deletes Dispatch’s data on this Mac and starts again from the setup sheet", detailBelow: true,
                           info: "Dispatch quits, removes its agent hooks, Pi extension and ~/.dispatch from this Mac, deletes its settings, saved spaces and terminal output, drafts, saved hosts and SSH choices and its diagnostics, then opens again as on a fresh install. Your color schemes (~/.config/dispatch/themes) and the dictation models are kept. Nothing changes on your SSH hosts.") {
                    Button("Reset…") { confirmingReset = true }
                        .accessibilityIdentifier("settings-reset-dispatch")
                }
            }
        }
    }

    /// Text's first row: the terminal's font, with chat's, the interface's and ligatures folded under its options button. Only
    /// the button opens it: a tap on the row would reach the dropdown too.
    @ViewBuilder private var fontRow: some View {
        let fold = Fold(title: "Chat and interface fonts, ligatures",
                        changed: changed { [AnyHashable($0.chatFont), $0.interfaceFont, $0.fontLigatures] },
                        isExpanded: $fontExpanded)
        row("Font", detail: "installed fonts too · chat: \(chatFontName) · interface: \(interfaceFontName)") {
            // The button beside a dropdown as wide as every other, so the column lines up, folds included.
            HStack(spacing: 8) {
                foldButton(fold, card: "Font")
                dropdown("Terminal font", selection: $draft.fontFamily, choices: fonts, fontName: { $0 })
                    .help("Dispatch's fonts and every monospaced font installed on this Mac")
            }
        }
        if fontExpanded {
            foldedOptions {
                cardOption("Chat font", detail: "Same as code follows the font above", detailBelow: true) {
                    dropdown("Chat font", selection: Binding(get: { draft.chatFont.rawValue }, set: {
                        if let choice = ChatFont(rawValue: $0) { draft.chatFont = choice }
                    }), choices: ChatFont.allCases.map(\.rawValue), fontName: { title in
                        // Each choice in its own face: the system's designs from previewFont, only Same as code in the terminal's.
                        switch ChatFont(rawValue: title) {
                        case let font?: font.postScriptName ?? draft.fontFamily
                        case nil: draft.fontFamily
                        }
                    }, fontScale: { ChatFont(rawValue: $0)?.sizeScale ?? 1 },
                       previewFont: { title, size in ChatFont(rawValue: title)?.systemFont(ofSize: size) })
                }
                cardOption("Interface font", detail: "tabs, the sidebar, Files, Git and Settings", detailBelow: true) {
                    // Same as code in the terminal's font, as chat's; San Francisco from previewFont.
                    dropdown("Interface font", selection: Binding(get: { draft.interfaceFont.rawValue }, set: {
                        if let choice = InterfaceFont(rawValue: $0) { draft.interfaceFont = choice }
                    }), choices: InterfaceFont.allCases.map(\.rawValue), fontName: { _ in draft.fontFamily },
                       previewFont: { title, size in
                        InterfaceFont(rawValue: title) == .system ? ChatFont.system.systemFont(ofSize: size * AppFont.systemScale) : nil
                    })
                        .accessibilityIdentifier("settings-interface-font")
                }
                cardOption("Ligatures", detail: "-> and != drawn as one symbol, in fonts that have them", detailBelow: true) {
                    settingToggle("Ligatures", isOn: $draft.fontLigatures)
                        .accessibilityIdentifier("settings-font-ligatures")
                }
            }
        }
    }

    /// Chat's font as Font's detail names it: SF for the system's, the terminal's for Same as code.
    private var chatFontName: String {
        switch draft.chatFont {
        case .system: "SF"
        case .sameAsCode: draft.fontFamily
        default: draft.chatFont.rawValue
        }
    }

    /// The interface font as Font's detail names it: SF for the system's, the terminal's for Same as code.
    private var interfaceFontName: String { draft.interfaceFont == .system ? "SF" : draft.fontFamily }

    /// Text's second row: the size of terminal and chat text, with their line spacing folded under its options button,
    /// which alone opens it (a row tap would reach the slider).
    @ViewBuilder private var sizeRow: some View {
        let fold = Fold(title: "Line spacing", changed: changed { [$0.lineSpacing] }, isExpanded: $sizeExpanded)
        row("Size", detail: "\(draft.lineSpacing.title.lowercased()) line spacing") {
            // The button beside a slider row as wide as every other, Line spacing's below included.
            HStack(spacing: 8) {
                foldButton(fold, card: "Size")
                HStack(spacing: 12) {
                    SettingsSlider(value: $draft.fontSize, range: 8...22, step: 0.5, label: "Font size",
                                   identifier: "settings-font-size").frame(height: 20)
                        .help("8–22 pt · 0.5 pt steps")
                    (Text(draft.fontSize.formatted(.number.precision(.fractionLength(0...1))))
                        .foregroundColor(Chrome.ink) + Text(" pt").foregroundColor(Chrome.muted))
                        .font(typography, .label).monospacedDigit().fixedSize()
                        .frame(width: sliderValueWidth, alignment: .trailing)
                }.frame(width: pickerWidth)
            }
        }
        if sizeExpanded {
            foldedOptions {
                cardOption("Line spacing", detail: "terminal rows and chat lines", detailBelow: true) {
                    let order = LineSpacing.allCases
                    let spacing = { (value: Double) in order[min(order.count - 1, max(0, Int(value.rounded())))] }
                    HStack(spacing: 12) {
                        SettingsSlider(value: Binding(get: { Double(order.firstIndex(of: draft.lineSpacing) ?? 1) },
                                                      set: { draft.lineSpacing = spacing($0) }),
                                       range: 0...Double(order.count - 1), step: 1, label: "Line spacing",
                                       identifier: "settings-line-spacing", stops: true, describe: { spacing($0).title })
                            .frame(height: 20)
                        Text(draft.lineSpacing.title).foregroundColor(Chrome.ink)
                            .font(typography, .label).fixedSize()
                            .frame(width: sliderValueWidth, alignment: .trailing)
                    }.frame(width: pickerWidth)
                }
            }
        }
    }

    /// The Cursor menu's checked item, below the shapes.
    private static let blinkingCursor = "Blinking"

    /// Colors' row under Follow system (and Nautical): how the window and its terminals look, folded like General's
    /// Tabs & spaces; its title opens it too. The sidebar's size, terminal opacity, text contrast, colorblind mode, host
    /// colors, the sidebar in the terminal's color, Liquid Glass, then animations.
    @ViewBuilder private var appearanceOptions: some View {
        // A switch that can't be changed here (no Liquid Glass on this system) isn't counted.
        let fold = Fold(title: "Appearance", changed: changed {
            [$0.terminalOpacity, $0.showHostColors, $0.textContrast, $0.sidebarStyle, $0.colorVision, $0.animations]
                + (LiquidGlassStore.supported ? [$0.liquidGlass] : [])
        }, isExpanded: $appearanceExpanded)
        row("Appearance", detail: "space size, opacity, contrast, host colors, glass and animations") { foldButton(fold, card: "Appearance") }
            .contentShape(Rectangle()).onTapGesture { toggle(fold) }
        if appearanceExpanded {
            foldedOptions {
                // From the densest list to the roomiest, read out by name.
                cardOption("Space size") {
                    let order = SidebarStyle.bySize
                    HStack(spacing: 12) {
                        SettingsSlider(value: Binding(get: { Double(order.firstIndex(of: draft.sidebarStyle) ?? 0) },
                                                      set: { draft.sidebarStyle = order[min(order.count - 1, max(0, Int($0.rounded())))] }),
                                       range: 0...Double(order.count - 1), step: 1, label: "Space size",
                                       identifier: "space-list-style", stops: true,
                                       describe: { order[min(order.count - 1, max(0, Int($0.rounded())))].label })
                            .frame(height: 20)
                        Text(draft.sidebarStyle.label).foregroundColor(Chrome.ink)
                            .font(typography, .label).fixedSize()
                            .frame(width: sliderValueWidth, alignment: .trailing)
                    }.frame(width: pickerWidth)
                }
                cardOption("Terminal opacity", detail: draft.terminalOpacity < 1 ? "the desktop shows through terminals" : nil,
                           detailBelow: true) {
                    HStack(spacing: 12) {
                        SettingsSlider(value: $draft.terminalOpacity, range: Preferences.terminalOpacityRange, step: 0.05,
                                       label: "Terminal opacity", identifier: "settings-terminal-opacity").frame(height: 20)
                        Text(draft.terminalOpacity.formatted(.percent.precision(.fractionLength(0))))
                            .foregroundColor(Chrome.ink).font(typography, .label).monospacedDigit().fixedSize()
                            .frame(width: sliderValueWidth, alignment: .trailing)
                    }.frame(width: pickerWidth)
                }
                cardOption("Improve text contrast", detail: "brightens faint colors, keeps their hue", detailBelow: true) {
                    dropdown("Improve text contrast", selection: Binding(get: { draft.textContrast.title }, set: { title in
                        if let contrast = TextContrast.allCases.first(where: { $0.title == title }) { draft.textContrast = contrast }
                    }), choices: TextContrast.allCases.map(\.title))
                        .accessibilityIdentifier("improve-text-contrast")
                        .help("Raises faint terminal text to 4.5:1 against its background. Applies at once to open terminals.")
                }
                cardOption("Colorblind-friendly", detail: "lists and makes only colorblind-safe schemes", detailBelow: true) {
                    settingToggle("Colorblind-friendly", isOn: Binding(get: { draft.colorVision != .typical },
                                                                       set: { draft.colorVision = $0 ? .redGreen : .typical }))
                        .accessibilityIdentifier("settings-colorblind")
                }
                if draft.colorVision != .typical {
                    // Under Colorblind-friendly, which it refines, indented as its own row was.
                    cardOption("Color blindness", detail: draft.colorVision.detail, detailBelow: true) {
                        dropdown("Color blindness", selection: Binding(
                            get: { draft.colorVision.title },
                            set: { title in
                                if let vision = ColorVision.allCases.first(where: { $0.title == title }) { draft.colorVision = vision }
                            }), choices: [ColorVision.redGreen, .blueYellow].map(\.title))
                    }.padding(.leading, 16)
                }
                cardOption("Color-code remote hosts", detail: "colored or gray icons, tabs and borders", detailBelow: true) {
                    settingToggle("Color-code remote hosts", isOn: $draft.showHostColors)
                        .accessibilityIdentifier("settings-host-colors")
                        .help("Tints remote tabs, borders and sidebar items in each host’s color. Off, they’re marked in gray.")
                }
                // Only an older system, where the switch is off and disabled, says why.
                cardOption("Liquid Glass", detail: LiquidGlassStore.supported ? nil : "requires macOS 26 or later", detailBelow: true) {
                    settingToggle("Liquid Glass", isOn: $draft.liquidGlass)
                        .disabled(!LiquidGlassStore.supported)
                        .accessibilityIdentifier("settings-liquid-glass")
                }
                cardOption("Enable animations", detail: "off, as Reduce Motion in System Settings › Accessibility", detailBelow: true) {
                    settingToggle("Enable animations", isOn: $draft.animations)
                        .accessibilityIdentifier("settings-animations")
                }
            }
        }
    }

    /// Whether the app follows the system's light or dark, Nautical once unlocked, the window's appearance and colorblind
    /// mode; then the color schemes for the side the gallery's switch picks, drawn in their own colors, a click choosing
    /// one; then New…, Add File… and Import…. The switch is the light or dark choice when the app doesn't follow the
    /// system; while it does, it only picks the side being chosen for, starting on the system's.
    private var themeSettings: some View {
        let nautical = draft.appTheme == .nautical
        let following = draft.appTheme == .automatic
        let systemDark = SidebarThemeStore.systemIsDark
        return VStack(spacing: 8) {
            settingsGroup("Colors") {
                // Turned off, the app takes the side the gallery shows: the system's, unless the switch picked the other.
                row("Follow system", detail: "light or dark, as macOS is") {
                    settingToggle("Follow system", isOn: Binding(get: { following }, set: { follow in
                        draft.appTheme = follow ? .automatic : (schemeSideLight ?? !systemDark) ? .light : .dark
                    })).disabled(nautical).accessibilityIdentifier("settings-follow-system")
                }.opacity(nautical ? 0.5 : 1)
                // Nautical, the easter egg, is dark only; off, the app follows the system again.
                if SidebarThemeStore.shared.nauticalUnlocked || nautical {
                    row("⚓ Nautical", detail: "harbour radar chrome, radio-log chat") {
                        settingToggle("Nautical", isOn: Binding(get: { nautical }, set: { draft.appTheme = $0 ? .nautical : .automatic }))
                            .accessibilityIdentifier("settings-nautical")
                    }
                }
                appearanceOptions
            }
            ColorSchemeGallery(draft: $draft, schemes: schemes.filtered(for: draft.colorVision),
                               light: Binding(get: {
                                   following ? schemeSideLight ?? !systemDark : !draft.appTheme.isDark(systemIsDark: systemDark)
                               }, set: { light in
                                   if following { schemeSideLight = light } else if !nautical { draft.appTheme = light ? .light : .dark }
                               }),
                               switchable: !nautical, following: following, systemLight: !systemDark,
                               matching: matchingScheme(light:), schemesChanged: reloadSchemes,
                               importSchemes: { open(.importExport) }, surprise: surpriseScheme(light:),
                               useNow: { draft.appTheme = $0 ? .light : .dark },
                               allCustom: schemes.custom.count)
        }
    }

    /// The Dispatch tile's colors on the `light` or dark side: dispatch-black under the app theme's own palette, as the
    /// terminal draws it (TerminalRuntime's config).
    private func matchingScheme(light: Bool) -> TerminalTheme? {
        TerminalTheme(text: Self.dispatchBlack + "\n" + draft.appTheme.sidebarTheme(systemIsDark: !light).defaultColorSchemeOverrides)
    }

    private static let dispatchBlack = (try? String(contentsOf: System.resources.appendingPathComponent("ghostty/themes/dispatch-black"),
                                                    encoding: .utf8)) ?? ""

    /// Surprise me: a new random scheme for the `light` or dark side (and the colorblind mode), in place of that side's last
    /// surprise, used at once.
    private func surpriseScheme(light: Bool) {
        let dark = !light
        // Seeded from System so a replayed test sees the same surprise.
        let bytes = System.uuid().uuid
        let seed = [bytes.0, bytes.1, bytes.2, bytes.3, bytes.4, bytes.5, bytes.6, bytes.7].reduce(UInt64(0)) { $0 << 8 | UInt64($1) }
        do {
            let name = try SurpriseScheme.make(light: !dark, vision: draft.colorVision, seed: seed)
            reloadSchemes()
            if dark { draft.theme = name } else { draft.lightTheme = name }
        } catch { self.error = "Could not make a random scheme: \(error.localizedDescription)" }
    }

    /// The schemes on disk changed (made, edited, added, imported, deleted): list them again, and let terminals and chat
    /// read the scheme in use again, which may be the one that changed under the same name.
    private func reloadSchemes() {
        schemes = ColorSchemes(directory: System.resources.appendingPathComponent("ghostty/themes"))
        try? TerminalRuntime.shared.apply(TerminalRuntime.shared.preferences)
    }

    /// Whole features, each with its options: Chat mode and its agents, tmux and herdr sessions as spaces, files mode
    /// and git, attention notifications, the remote helper, and dictation.
    private var featureSettings: some View {
        VStack(spacing: 8) {
            // An agent on or off for Chat on every machine; Hosts chooses where its hooks are installed.
            integrationCard("Chat mode", detail: "coding agent CLIs as chat",
                            privacy: "Reads the agents' transcripts, in memory only. Their hooks go into their own config: on this Mac only for agents you install in Hosts › This Mac (or Yes at setup), on SSH hosts as each host allows.",
                            enabled: chatEnabled, fold: chatFold) {
                cardOption("While the agent works", detail: "⏎ queues the message for after the turn, or steers it into the turn; ⌥⌘⏎ does the other",
                           detailBelow: true) {
                    choice("While the agent works", $draft.chatSendWhileWorking)
                        .accessibilityIdentifier("settings-chat-send-while-working")
                }
                cardOption("Open agents in", detail: "what a tab shows when an agent starts in its terminal; its Chat switch shows the other",
                           detailBelow: true) {
                    choice("Open agents in", $draft.chatAgentStart)
                        .accessibilityIdentifier("settings-chat-agent-start")
                }
                cardOption("Tool steps", detail: "how a turn's tool groups show until you open or close one", detailBelow: true) {
                    // A range, from none to every step, set as Line spacing is: a slider with a stop per choice.
                    let order: [ChatToolGroupDisclosure] = [.collapsed, .current, .all]
                    let steps = { (value: Double) in order[min(order.count - 1, max(0, Int(value.rounded())))] }
                    HStack(spacing: 12) {
                        SettingsSlider(value: Binding(get: { Double(order.firstIndex(of: draft.chatToolSteps) ?? 1) },
                                                      set: { draft.chatToolSteps = steps($0) }),
                                       range: 0...Double(order.count - 1), step: 1, label: "Tool steps",
                                       identifier: "settings-chat-tool-steps", stops: true, describe: { steps($0).title })
                            .frame(height: 20)
                        // As wide as the longest choice ("Current step"), so the slider keeps its length.
                        Text(draft.chatToolSteps.title).foregroundColor(Chrome.ink)
                            .font(typography, .label).fixedSize()
                            .frame(width: typography.expanded(84), alignment: .trailing)
                    }.frame(width: pickerWidth)
                }
                ForEach(TerminalRuntime.shared.chat.listedLaunches, id: \.key) { agentRow($0) }
            }.accessibilityIdentifier("settings-agents")
            if let chatError = TerminalRuntime.shared.chat.error {
                Text(chatError).font(typography, .body).foregroundStyle(.red).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            // One switch for every multiplexer: on while any is, and it turns them all on or off.
            integrationCard("Tmux & herdr", detail: "open sessions as native spaces with tmux -CC or herdr",
                            enabled: Binding(get: { multiplexers.contains { draft.spaces[on: $0] } },
                                             set: { on in for name in multiplexers { draft.spaces[on: name] = on } }),
                            fold: Fold(title: "Multiplexers", changed: changed { preferences in multiplexers.map { preferences.spaces[on: $0] } },
                                       isExpanded: $multiplexersExpanded)) {
                ForEach(multiplexers, id: \.self) { name in
                    cardOption(name, detail: sessionDetail(name), detailBelow: true) {
                        settingToggle("Open \(name) sessions as spaces", isOn: $draft.spaces[on: name])
                    }
                }
                Text("The tab that started a session closes once it opens as a space.")
                    .font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 7)
            }
            // Git (the commit log with the uncommitted changes, and the sidebar's branch names) is one of Files' options.
            integrationCard("Files", detail: "list, preview, drag · git commits · ⇧⌘F",
                            enabled: $draft.filesEnabled,
                            fold: Fold(title: "Options",
                                       changed: changed { [$0.gitEnabled, $0.filesDragAndDrop, $0.filesShowHidden, $0.filesPreviews] },
                                       isExpanded: $filesOptionsExpanded)) {
                cardOption("Git", detail: "commit log, uncommitted changes and the sidebar's branch names", detailBelow: true) {
                    settingToggle("Git", isOn: $draft.gitEnabled)
                        .accessibilityIdentifier("settings-git")
                }
                cardOption("Drag and drop", detail: "copy files to and from Finder, or onto a terminal as paths",
                           detailBelow: true) {
                    settingToggle("Drag and drop", isOn: $draft.filesDragAndDrop)
                        .accessibilityIdentifier("settings-files-drag-and-drop")
                }
                cardOption("Show hidden files", detail: "dotfiles and ignored folders, in new tabs; the header's eye (⇧⌘.) sets each tab",
                           detailBelow: true) {
                    settingToggle("Show hidden files", isOn: $draft.filesShowHidden)
                        .accessibilityIdentifier("settings-files-show-hidden")
                }
                cardOption("Disable file previews", detail: "a file shows its kind, size and date; none is opened to show it",
                           detailBelow: true) {
                    settingToggle("Disable file previews", isOn: Binding(get: { !draft.filesPreviews }, set: { draft.filesPreviews = !$0 }))
                        .accessibilityIdentifier("settings-files-disable-previews")
                }
            }
                .accessibilityIdentifier("settings-files")
            // One switch for banners and the Dock badge (either one still on, an older split choice, shows it on); the
            // rest folded until asked for.
            // macOS refusing banners takes the detail's place, with the way to allow them.
            let denied = draft.attentionNotifications && attention?.notificationsDenied == true
            integrationCard("Notifications", detail: denied ? "Notifications are off for Dispatch in System Settings." : "dock badge and banner below tabs",
                            detailWarning: denied,
                            detailLink: denied ? DetailLink(title: "Open Settings", identifier: "settings-notifications-open-system") {
                                if let url = AttentionCoordinator.systemSettingsURL { NSWorkspace.shared.open(url) }
                            } : nil,
                            enabled: Binding(get: { draft.attentionNotifications || draft.attentionDockBadge },
                                             set: { draft.attentionNotifications = $0; draft.attentionDockBadge = $0 }),
                            fold: Fold(title: "Options",
                                       changed: changed { [$0.attentionSound, $0.attentionTextContent] + (draft.appTheme == .nautical ? [$0.shipsBell] : []) },
                                       isExpanded: $notificationsExpanded)) {
                cardOption("Sound", detail: "play a sound for new background attention", detailBelow: true) {
                    settingToggle("Attention sound", isOn: $draft.attentionSound)
                }
                cardOption("Display text content", detail: "show the tab, space, host and message preview", detailBelow: true,
                           privacy: "Banners show the tab, its space and host, and the start of the agent's reply, and can appear on the lock screen.") {
                    settingToggle("Display text content", isOn: $draft.attentionTextContent)
                        .accessibilityIdentifier("settings-notification-text")
                }
                if draft.appTheme == .nautical {
                    cardOption("Ship's bell", detail: "two bells when an agent finishes in the background", detailBelow: true) {
                        settingToggle("Ship's bell", isOn: $draft.shipsBell)
                            .accessibilityIdentifier("settings-ships-bell")
                    }
                }
            }.accessibilityIdentifier("settings-notifications")
            .onAppear { attention?.refreshAuthorization() }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                attention?.refreshAuthorization()
            }
            if let error = attention?.notificationError {
                Text(error).font(typography, .body).foregroundStyle(Chrome.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 4)
            }
            remoteHelperSettings
            dictationSettings
        }.task { TerminalRuntime.shared.chat.loadLaunches() }
    }

    /// Settings › Remote helper › Idle UDP session (Preferences.moshServerNetworkTimeout); nil is the helper's own 24 hours.
    private static let idleUDPSessions: [(title: String, seconds: Int?)] = [("1 hour", 3600), ("8 hours", 28800), ("24 hours", nil), ("7 days", 604800)]

    /// The helper Dispatch uploads to SSH hosts for stats, files and remote chat; off, hosts connect over plain SSH.
    /// Without Auto-confirm, a new host asks which features to allow; with it, the helper gets the defaults except UDP.
    private var remoteHelperSettings: some View {
        integrationCard("Remote helper", detail: "uploads to ~/.dispatch",
                        privacy: "On each SSH host the helper can see processes, files you can read, agent transcripts and Git, as features allow.",
                        enabled: $draft.enableHostDetection,
                        fold: Fold(title: "Options", changed: changed { [$0.autoGrantNewHosts, $0.autoReconnectSSH, $0.moshServerNetworkTimeout] },
                                   isExpanded: $remoteHelperExpanded)) {
            cardOption("Auto-confirm uploads", detail: "new hosts get all features except UDP", detailBelow: true,
                       privacy: "Skips choosing what the helper may see on a new host.") {
                settingToggle("Auto-confirm uploads", isOn: $draft.autoGrantNewHosts)
                    .accessibilityIdentifier("settings-auto-confirm-uploads")
                    .help("The helper can see processes, files you can read, agent transcripts and Git. It is kept in a versioned folder in ~/.dispatch on each host.")
            }
            cardOption("Reconnect automatically", detail: "after a drop, with your keys or SSH agent", detailBelow: true) {
                settingToggle("Reconnect automatically", isOn: $draft.autoReconnectSSH)
                    .accessibilityIdentifier("settings-ssh-auto-reconnect")
                    .help("For connections with the helper, retrying after sleep or a network change. Hosts that ask for a password, connections you disconnect, and hosts reopened at launch wait for Reconnect.")
            }
            cardOption("Idle UDP session", detail: "a host's UDP helper quits when unheard this long · after restart", detailBelow: true) {
                dropdown("Idle UDP session", selection: Binding(
                    get: { Self.idleUDPSessions.first { $0.seconds == draft.moshServerNetworkTimeout }?.title ?? "\(draft.moshServerNetworkTimeout ?? 0) seconds" },
                    set: { title in
                        if let choice = Self.idleUDPSessions.first(where: { $0.title == title }) { draft.moshServerNetworkTimeout = choice.seconds }
                    }), choices: Self.idleUDPSessions.map(\.title))
                    .accessibilityIdentifier("settings-mosh-server-network-timeout")
                    .help("mosh's MOSH_SERVER_NETWORK_TMOUT: a session left behind (its tab closed or this Mac asleep while the network was down) frees its UDP port after this long. Applies to helpers started after Dispatch restarts.")
            }
        }
            .accessibilityIdentifier("settings-remote-helper")
    }

    /// How the first wake word is said: "Dispatch".
    private var wakeWord: String { WakeWordsSetting.title(draft.dictationWakeWords.first ?? "dispatch") }

    /// Chat dictation's engine; choosing Whisper lists its models to download and pick from, choosing Parakeet shows its
    /// one.
    private var dictationSettings: some View {
        integrationCard("Dictation", detail: "always local & on-device",
                        privacy: "Listens only while you dictate; audio stays in memory. The text goes into the draft, which is saved.",
                        enabled: $draft.dictationEnabled,
                        fold: Fold(title: "Options",
                                   changed: changed {
                                       [$0.dictationEngine, $0.dictationNavigation, $0.dictationWakeWords,
                                        $0.dictationReadReplies] + (draft.dictationEngine == .whisper ? [$0.whisperModel] : [])
                                   },
                                   isExpanded: $dictationExpanded)) {
            cardOption("Engine", detail: "Apple: macOS language · Whisper: many · Parakeet: 25 European",
                       detailBelow: true) {
                dropdown("Dictation engine", selection: Binding(get: { draft.dictationEngine.title }, set: { title in
                    if let engine = DictationEngine.allCases.first(where: { $0.title == title }) { draft.dictationEngine = engine }
                }), choices: DictationEngine.allCases.map(\.title))
            }
            cardOption("Navigate by voice", detail: "say “\(wakeWord), …” to switch spaces, tabs or the sidebar\ne.g. “\(wakeWord), billing tab 2”, “\(wakeWord), hide sidebar”",
                       detailBelow: true) {
                settingToggle("Navigate by voice", isOn: $draft.dictationNavigation)
                    .accessibilityIdentifier("settings-dictation-navigation")
            }
            cardOption("Wake words", detail: "what voice commands start with · one word each",
                       detailBelow: true) {
                if draft.dictationWakeWords != VoiceCommand.defaultWakeWords {
                    Button("Restore default") { draft.dictationWakeWords = VoiceCommand.defaultWakeWords }
                        .buttonStyle(.plain).font(typography, .body).foregroundStyle(accent)
                        .accessibilityIdentifier("settings-wake-words-restore")
                }
            }
            WakeWordsSetting(words: $draft.dictationWakeWords, engine: draft.dictationEngine, model: draft.whisperModel)
            cardOption("Read replies aloud", detail: "in conversation mode: this chat's replies and questions,\nand a word when other agents finish or need you",
                       detailBelow: true, privacy: "Anyone nearby hears the replies, permission requests and questions.") {
                settingToggle("Read replies aloud", isOn: $draft.dictationReadReplies)
                    .accessibilityIdentifier("settings-dictation-read-replies")
            }
            if draft.dictationEngine == .whisper {
                ForEach(WhisperModel.allCases) { model in
                    VStack(spacing: 0) {
                        separator
                        DictationModelRow(model: .whisper(model), selected: draft.whisperModel == model) { draft.whisperModel = model }
                            .padding(.vertical, 7)
                    }
                }
                Text("from huggingface.co, kept on this Mac · click a downloaded one to use it")
                    .font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 9)
            } else if draft.dictationEngine == .parakeet {
                separator
                DictationModelRow(model: .parakeet, selected: true) {}
                    .padding(.vertical, 7)
                Text("NVIDIA's Parakeet TDT 0.6B v3 (CC BY 4.0) as Core ML models converted by FluidInference,\nfrom huggingface.co, kept on this Mac · runs on the Neural Engine")
                    .font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 9)
            }
        }.accessibilityIdentifier("settings-dictation")
    }

    /// Scrollback as Tabs & spaces' detail names it: "scrollback" (automatic), "10 MB scrollback", "10,000-line scrollback".
    private var scrollbackDetail: String {
        switch draft.scrollback {
        case .automatic: "scrollback"
        case .unlimited: "unlimited scrollback"
        case .small, .large: "\(draft.scrollback.title) scrollback"
        case .lines10k, .lines100k: draft.scrollback.title.replacingOccurrences(of: " lines", with: "-line") + " scrollback"
        }
    }

    /// Terminal's row above Security, folded; its title opens it too: what comes back at launch, what a new tab starts
    /// (folder, shell, startup command, scrollback), then how tabs and spaces are listed (git branches, the sidebar
    /// with one space, tab names, vertical tabs), and a program's bell. The detail summarizes the launch settings and
    /// says "vertical tabs" while they are on; the badge counts the choices that differ from defaults. How the window
    /// looks is under Theme › Appearance.
    @ViewBuilder private var tabsAndSpacesOptions: some View {
        // A switch that can't be changed here (git off) isn't counted.
        let fold = Fold(title: "Tabs & spaces", changed: changed {
            [$0.rememberHosts, $0.restoreTerminalOutput, $0.startingDirectory, $0.shell, $0.startupCommand, $0.scrollback.rawValue,
             $0.hideSingleSpace, $0.automaticTabNames, $0.verticalTabs, $0.bell.rawValue] + (draft.gitEnabled ? [$0.showGitBranches] : [])
        }, isExpanded: $tabsAndSpacesExpanded)
        let launch = !draft.rememberHosts ? "starts fresh" : draft.restoreTerminalOutput ? "reopens spaces and history" : "reopens spaces"
        let folder = draft.startingDirectory == "/" ? "/" : draft.startingDirectory.replacingOccurrences(of: System.home.path, with: "~")
        let shell = draft.shellProgram.map { ($0 as NSString).lastPathComponent } ?? "login shell"
        let command = draft.startupCommand.trimmingCharacters(in: .whitespaces)
        // The startup command last: the longest, it is the one cut short.
        row("Tabs & spaces", detail: ([launch, folder, shell, scrollbackDetail] + (draft.verticalTabs ? ["vertical tabs"] : []) + (command.isEmpty ? [] : ["runs \(command)"])).joined(separator: " · ")) {
            foldButton(fold, card: "Tabs & spaces")
        }
            .contentShape(Rectangle()).onTapGesture { toggle(fold) }
            .accessibilityIdentifier("settings-tabs-and-spaces")
        if tabsAndSpacesExpanded {
            foldedOptions {
                launchOption
                startingFolderOption
                shellOption
                startupCommandOption
                cardOption("Scrollback", detail: draft.scrollback == .automatic ? "sized to this Mac’s RAM"
                        : draft.scrollback.lines != nil ? "lines each new tab keeps · within this Mac’s RAM size" : "history each new tab keeps",
                           detailBelow: true) {
                    dropdown("Scrollback", selection: Binding(get: { draft.scrollback.title }, set: { title in
                        if let size = Scrollback.allCases.first(where: { $0.title == title }) { draft.scrollback = size }
                    }), choices: Scrollback.sizes.map(\.title) + [SettingsDropdown.separator] + Scrollback.lineCounts.map(\.title))
                        .help("Unlimited keeps every line until the tab closes, in memory. A number of lines also keeps the automatic size limit: the first one reached drops the oldest lines.")
                }
                cardOption("Show git branch in spaces", detail: draft.gitEnabled ? "each folder's current branch, in the sidebar" : "needs Git, in Features › Files",
                           detailBelow: true) {
                    settingToggle("Show git branch in spaces", isOn: $draft.showGitBranches)
                        .disabled(!draft.gitEnabled)
                        .accessibilityIdentifier("show-git-branch")
                }
                // Off by default: one space needs no sidebar until asked for (the setting is stored as hiding).
                cardOption(draft.verticalTabs ? "Show sidebar with one tab" : "Show sidebar with one space") {
                    settingToggle("Show sidebar with one space", isOn: Binding(get: { !draft.hideSingleSpace }, set: { draft.hideSingleSpace = !$0 }))
                }
                cardOption("Automatic tab names", detail: "an agent's title, a program's own, or the folder", detailBelow: true) {
                    settingToggle("Automatic tab names", isOn: $draft.automaticTabNames)
                        .help("An agent's conversation title, a running program's own title, or the folder at an idle prompt. Off shows the terminal title. Renamed tabs keep their names.")
                }
                cardOption("Vertical tabs", detail: "the sidebar lists the space's tabs, no tab strips", detailBelow: true) {
                    settingToggle("Vertical tabs", isOn: $draft.verticalTabs)
                        .accessibilityIdentifier("settings-vertical-tabs")
                        .help("Shows a space's tabs in the sidebar instead of tab strips. Choosing a space goes into it; Back returns to the spaces.")
                }
                // A program's BEL: in the tab you look at, the alert sound or a flash; a tab elsewhere gets a bell mark.
                cardOption("Bell", detail: draft.bell == .off ? "programs' bells are ignored" : "other tabs show a bell mark",
                           detailBelow: true) {
                    dropdown("Bell", selection: Binding(get: { draft.bell.title }, set: { title in
                        if let bell = TerminalBell.allCases.first(where: { $0.title == title }) { draft.bell = bell }
                    }), choices: TerminalBell.allCases.map(\.title))
                    .accessibilityIdentifier("settings-bell")
                }
            }
        }
    }

    /// Where new spaces start: Home, the root folder, or a folder chosen under Custom… (listed by its path once chosen).
    private var startingFolderOption: some View {
        let home = System.home.path, path = draft.startingDirectory
        let homeTitle = "Home (~)", rootTitle = "Root (/)", customTitle = "Custom…"
        let shown = path == home ? homeTitle : path == "/" ? rootTitle : path.replacingOccurrences(of: home, with: "~")
        return cardOption("Starting folder", detail: "where new spaces start", detailBelow: true) {
            dropdown("Starting folder", selection: Binding(get: { shown }, set: { choice in
                switch choice {
                case homeTitle: draft.startingDirectory = home
                case rootTitle: draft.startingDirectory = "/"
                case customTitle: chooseFolder()
                default: break
                }
            }), choices: [homeTitle, rootTitle] + (path == home || path == "/" ? [] : [shown]) + [customTitle])
            .help(path)
        }
    }

    /// A line typed into each new local shell as it starts, saved on Return.
    @ViewBuilder private var startupCommandOption: some View {
        cardOption("Startup command", detail: "typed into each new local shell; empty types nothing", detailBelow: true) {
            TextField("tmux new -A -s main", text: Binding(get: { startupDraft ?? draft.startupCommand }, set: { startupDraft = $0 }))
                .textFieldStyle(.roundedBorder).font(typography.code(.label))
                .frame(width: pickerWidth)
                .focused($typing, equals: .startup)
                .onSubmit(commitStartup)
                .onDisappear(perform: commitStartup)
                .accessibilityIdentifier("settings-startup-command")
                .help("Typed at the first prompt of new local tabs, as if you had. SSH, tmux and herdr tabs are left alone. Saved as you leave the field.")
        }
    }

    /// The startup command as typed, saved: on Return, leaving the field, or Settings closing or going to the background.
    private func commitStartup() {
        if let startupDraft { draft.startupCommand = startupDraft.trimmingCharacters(in: .whitespaces) }
        startupDraft = nil
    }

    /// The custom shell as typed, saved as the startup command is.
    private func commitShell() {
        guard let typed = customShell?.trimmingCharacters(in: .whitespaces), typed != draft.shell else { return }
        draft.shell = typed
    }

    /// A chosen shell that isn't an executable here; tabs use the login shell instead.
    private var shellMissing: Bool {
        draft.shellProgram.map { !$0.hasPrefix("/") || !FileManager.default.isExecutableFile(atPath: $0) } ?? false
    }

    /// Tabs & spaces' first option, what comes back at launch, as one choice over Reopen spaces and Restore tab history, which needs it: nothing, the
    /// spaces, or the spaces with their tabs' previous output. A step down deletes what it no longer keeps: the saved
    /// session, or the saved output.
    private var launchOption: some View {
        let fresh = "Start fresh", spaces = "Reopen spaces", history = "Reopen spaces and history"
        let shown = !draft.rememberHosts ? fresh : draft.restoreTerminalOutput ? history : spaces
        let detail = switch shown {
        case fresh: "new spaces each time"
        case history: "spaces, tabs and their output"
        default: "spaces, tabs and splits"
        }
        return cardOption("On launch", detail: detail, detailBelow: true, privacy: "Keeps your spaces, tabs, folders and SSH destinations in a private file on this Mac. No passwords, keys or commands. "
            + "With history, also writes everything local and plain SSH tabs showed to disk on quit, including any secrets you typed or printed.") {
            dropdown("On launch", selection: Binding(get: { shown }, set: { choice in
                draft.rememberHosts = choice != fresh
                draft.restoreTerminalOutput = choice == history
            }), choices: [fresh, spaces, history])
                .accessibilityIdentifier("settings-on-launch")
                .help("Local shells restart in their last folder; remote hosts reopen disconnected. History saves the text of local and plain SSH tabs, and every tab's chat as far as it was loaded, when Dispatch quits normally (never after a crash), for the next launch only, excluded from backups and ignored after a week. Start fresh deletes the saved session; leaving history deletes the saved output and chats. Open tabs stay available.")
        }
    }

    /// What programs in terminals may do, folded like Tabs & spaces; its title opens it too. The detail reads out each switch's
    /// state, so folding hides the switches but not where they stand, the permissive default included.
    @ViewBuilder private var securityOptions: some View {
        let fold = Fold(title: "Security", changed: changed { [$0.allowClipboardWrites, $0.autoApproveUnsafePastes, $0.secureKeyboardEntry, $0.enableKittyGraphics] },
                        isExpanded: $securityExpanded)
        let state = [draft.allowClipboardWrites ? "programs can copy" : "no clipboard writes",
                     draft.autoApproveUnsafePastes ? "pastes approved" : "unsafe pastes ask",
                     draft.secureKeyboardEntry ? "secure keyboard" : "secure at password prompts",
                     draft.enableKittyGraphics ? "kitty images" : "no images"]
        row("Security", detail: state.joined(separator: " · "),
            privacy: "What programs in any tab, and other apps, can reach: your clipboard, your keystrokes and files on this Mac.") {
            foldButton(fold, card: "Security")
        }
            .contentShape(Rectangle()).onTapGesture { toggle(fold) }
        if securityExpanded {
            foldedOptions {
                cardOption("Programs can copy", detail: "to your clipboard, via OSC 52", detailBelow: true,
                           privacy: "Any program in any tab, remote hosts included, can replace your clipboard without asking.") {
                    settingToggle("Programs can copy", isOn: $draft.allowClipboardWrites)
                        .accessibilityIdentifier("settings-remote-clipboard")
                        .help("OSC 52, the kitty clipboard protocol and tmux buffers, in local and remote tabs alike. Programs can never read your clipboard.")
                }
                cardOption("Automatically approve unsafe pastes", detail: "off asks before a paste could run commands", detailBelow: true,
                           privacy: "Line breaks outside bracketed paste and embedded paste terminators can execute commands immediately. Ordinary bracketed pastes never ask.") {
                    settingToggle("Automatically approve unsafe pastes", isOn: $draft.autoApproveUnsafePastes)
                        .accessibilityIdentifier("settings-auto-approve-unsafe-pastes")
                }
                cardOption("Secure keyboard entry", detail: "other apps can't read what you type; off, only at password prompts", detailBelow: true,
                           privacy: "On: while Dispatch is the active app, apps with Input Monitoring see none of your keystrokes. Other apps' Option-only global hotkeys, some text expanders and keyboard tools stop working meanwhile. Off: the same protection only while the focused terminal waits for a password on this Mac (sudo, ssh's own prompt); a prompt on an SSH host can't be seen from here.") {
                    settingToggle("Secure keyboard entry", isOn: $draft.secureKeyboardEntry)
                        .accessibilityIdentifier("settings-secure-keyboard-entry")
                }
                cardOption("Kitty graphics", detail: "images in terminal; less secure", detailBelow: true,
                           privacy: "Output in a local tab can make Dispatch open any file on this Mac you can read.") {
                    settingToggle("Kitty graphics", isOn: $draft.enableKittyGraphics)
                        .help("Kitty's image protocol. Any output in a local tab, even a file you cat, can make Dispatch open a file on this Mac and decode it as an image; remote tabs can only send image data.")
                }
            }
        }
    }

    /// What new local tabs run: the login shell, a shell /etc/shells lists, or a command typed under Custom….
    /// SSH, tmux and herdr tabs keep their own.
    @ViewBuilder private var shellOption: some View {
        let login = "Login shell" + (System.machine.launch.shell.map { " (\(($0 as NSString).lastPathComponent))" } ?? "")
        let custom = customShell != nil || (!draft.shell.isEmpty && !shells.contains(draft.shell))
        cardOption("Shell", detail: shellMissing ? "not found; using the login shell" : "what new local tabs run", detailBelow: true) {
            dropdown("Shell", selection: Binding(get: { custom ? "Custom…" : draft.shell.isEmpty ? login : draft.shell }, set: { choice in
                switch choice {
                case login: customShell = nil; draft.shell = ""
                case "Custom…": customShell = draft.shell
                default: customShell = nil; draft.shell = choice
                }
            }), choices: [login] + shells + ["Custom…"])
        }
        if custom {
            HStack(spacing: 8) {
                TextField("/opt/homebrew/bin/fish -l", text: Binding(get: { customShell ?? draft.shell }, set: { customShell = $0 }))
                    .textFieldStyle(.roundedBorder).font(typography.code(.label))
                    .focused($typing, equals: .shell)
                    .onSubmit(commitShell)
                    .onDisappear(perform: commitShell)
                    .accessibilityIdentifier("settings-custom-shell")
            }.padding(.bottom, 9)
            Text("A program by its full path, then its arguments; saved as you leave the field.")
                .font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 9)
        }
    }

    /// The shells /etc/shells lists that exist here.
    /// bash, sh and zsh, the first of each /etc/shells lists that exists; any other shell goes under Custom….
    static var listedShells: [String] {
        let text = (try? String(contentsOfFile: "/etc/shells", encoding: .utf8)) ?? ""
        let listed = text.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { $0.hasPrefix("/") && FileManager.default.isExecutableFile(atPath: $0) }
        return ["bash", "sh", "zsh"].compactMap { name in listed.first { ($0 as NSString).lastPathComponent == name } }
    }

    /// The modifiers that go with the digit keys. Recording one another group already uses swaps the two.
    private var keySettings: some View {
        VStack(spacing: 8) {
            settingsGroup("Number keys") {
                VStack(alignment: .leading, spacing: 4) {
                    Text("click, then hold the modifiers and release · ⌫ removes · esc cancels")
                    // What the modifier symbols on this page stand for, in the order macOS writes them.
                    Text(KeyGroups.names.map { "\($0.symbol) \($0.name.capitalized)" }.joined(separator: "   "))
                        .accessibilityIdentifier("settings-key-symbols")
                }.font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
                // Worded as in the ⌘/ shortcut sheet.
                row("Spaces", detail: ShortcutRow.spaceDigits) { keyRecorder("Spaces", \.spaces, digits: "1…9") }
                screenshotWarning(\.spaces, digits: 9)
                row("Tabs", detail: ShortcutRow.tabDigits) { keyRecorder("Tabs", \.tabs, digits: "1…9") }
                screenshotWarning(\.tabs, digits: 9)
                row("Splits", detail: ShortcutRow.splitDigits) { keyRecorder("Splits", \.splits, digits: "1…4, 6, 8") }
                screenshotWarning(\.splits, digits: 4) // 6 and 8 are no screenshot keys
                if let keyError {
                    Text(keyError).font(typography, .body).foregroundStyle(.red)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 8)
                        .accessibilityIdentifier("settings-keys-error")
                }
                let conflicts = [("spaces", \KeyGroups.spaces, 9), ("splits", \KeyGroups.splits, 4)].compactMap { name, group, count in
                    let symbols = draft.keyGroups.symbols(group), flags = draft.keyGroups[keyPath: group]
                    let digits = flags.isEmpty ? [] : ApplicationMenu.desktopShortcutConflicts(modifiers: flags).filter { $0 <= count }
                    return digits.isEmpty ? nil : (name, digits.map { "\(symbols)\($0)" })
                }
                if !conflicts.isEmpty {
                    Text("\(conflicts.flatMap(\.1).joined(separator: ", ")) also switch macOS Desktops, which takes them before Dispatch. Choose other modifiers for \(conflicts.map(\.0).joined(separator: " and ")), or turn those off in System Settings › Keyboard › Keyboard Shortcuts › Mission Control.")
                        .font(typography, .body).foregroundStyle(Chrome.muted)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 8)
                        .accessibilityIdentifier("settings-desktop-shortcut-conflict")
                }
            }
            settingsGroup("Key bindings") {
                row("Prefix keys", detail: "⌃B, then a key; ⌃B twice sends ⌃B") {
                    dropdown("Prefix keys", selection: Binding(get: { draft.prefixKeys.label }, set: { label in
                        if let spaces = PrefixSpaces.allCases.first(where: { $0.label == label }) { draft.prefixKeys = spaces }
                    }), choices: PrefixSpaces.allCases.map(\.label))
                    .help("tmux and herdr spaces answer their tool's own keys; other spaces tmux's: c new tab, n/p next/previous tab, % and \" split, x close pane, d detach.")
                    .accessibilityIdentifier("settings-prefix-keys")
                }
                row("Dictate", detail: voiceKeyDetail) {
                    dropdown("Voice key", selection: Binding(get: { draft.dictationKey.title }, set: { title in
                        if let key = VoiceKey.allCases.first(where: { $0.title == title }) { draft.dictationKey = key }
                    }), choices: VoiceKey.allCases.map(\.title))
                    .disabled(!draft.dictationEnabled)
                    .accessibilityIdentifier("settings-voice-key")
                }
                if draft.dictationEnabled, draft.dictationKey == .function {
                    Text("macOS answers 🌐 too. To leave it to Dispatch, choose Do Nothing in System Settings › Keyboard › Press 🌐 key to.")
                        .font(typography, .body).foregroundStyle(Chrome.palette.warning)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
                        .accessibilityIdentifier("settings-voice-key-globe")
                }
                row("Option as Alt", detail: "the other Option key types é, @, {") {
                    dropdown("Option as Alt", selection: Binding(get: { draft.optionAsAlt.title }, set: { title in
                        if let keys = OptionKeys.allCases.first(where: { $0.title == title }) { draft.optionAsAlt = keys }
                    }), choices: OptionKeys.allCases.map(\.title))
                }
            }
        }
    }

    /// What holding and tapping the voice key do, and what else may answer it.
    private var voiceKeyDetail: String {
        guard draft.dictationEnabled else { return "Dictation is off in Features" }
        switch draft.dictationKey {
        case .off: return "the mic beside Send still works"
        default: return "hold: message · tap: conversation"
        }
    }

    /// Under the group whose modifiers are ⇧⌘: macOS's screenshot shortcuts take the digits it shares with them
    /// (⇧⌘3, ⇧⌘4 and ⇧⌘5) before Dispatch sees them.
    @ViewBuilder private func screenshotWarning(_ group: KeyPath<KeyGroups, NSEvent.ModifierFlags>, digits: Int) -> some View {
        if draft.keyGroups[keyPath: group] == [.shift, .command] {
            let keys = [3, 4, 5].filter { $0 <= digits }.map { "⇧⌘\($0)" }
            let list = keys.count > 1 ? keys.dropLast().joined(separator: ", ") + " and " + keys.last! : keys.joined()
            Text("macOS takes \(list) for screenshots first. To use them here, turn those off in System Settings › Keyboard › Keyboard Shortcuts › Screenshots.")
                .font(typography, .body).foregroundStyle(Chrome.palette.warning)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 8)
                .accessibilityIdentifier("settings-screenshot-shortcut-conflict")
        }
    }

    private func keyRecorder(_ title: String, _ group: WritableKeyPath<KeyGroups, NSEvent.ModifierFlags>, digits: String) -> some View {
        KeyGroupRecorder(title: title, modifiers: draft.keyGroups[keyPath: group], digits: digits) { flags in
            var next = draft.keyGroups
            let previous = next[keyPath: group]
            // Taking another group's modifiers swaps the two; unbinding takes nothing from anyone.
            for other in [\KeyGroups.spaces, \.tabs, \.splits] where !flags.isEmpty && other != group && next[keyPath: other] == flags {
                next[keyPath: other] = previous
            }
            next[keyPath: group] = flags
            keyError = next.problem
            if keyError == nil { draft.keyGroups = next }
        }
        .frame(width: pickerWidth, height: typography.expanded(27))
        .help("Click, then hold the modifiers for \(title.lowercased()) and release them. ⌫ removes the shortcut; Esc cancels.")
    }

    /// The hosts, then the Safety overview below them, folded.
    private var hostSettings: some View {
        VStack(spacing: 8) {
            // Always asked: offline hosts' spaces and every saved choice go too.
            SSHHostsSettings(workspace: workspace, permissions: sshPermissions, resetting: resettingSSH) { confirmingSSHReset = true }
            SafetyOverviewCard(workspace: workspace, permissions: sshPermissions, preferences: draft, isExpanded: $safetyExpanded)
        }.task { TerminalRuntime.shared.chat.loadLaunches() }
    }

    /// What Forget All removes, counted: the remote spaces and their tabs, the saved hosts and the logins' helper choices.
    private var hostsResetMessage: String {
        func count(_ n: Int, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }
        let remote = workspace.spaces.filter { $0.hostID != .local }
        let hosts = workspace.hosts.records.keys.filter { $0 != .local }.count
        let logins = sshPermissions.entries.count
        let live = hasActiveSSHConnections() ? "Disconnects every SSH connection, then closes " : "Closes "
        return live + "\(count(remote.count, "remote space")) (\(count(remote.reduce(0) { $0 + $1.tabs.count }, "tab"))) and forgets "
            + "\(count(hosts, "saved host")) with their cached data and the helper choices of \(count(logins, "SSH login")). "
            + "Remote tmux and herdr sessions and running programs keep running. Global preferences are kept."
    }

    /// Reset: Dispatch quits (the usual confirmation for running programs), then DispatchRemoval.resetLocal runs.
    private func resetDispatch() {
        (NSApp.delegate as? AppDelegate)?.resetOnQuit = true
        NSApp.terminate(nil)
    }

    private func resetHosts() {
        guard !resettingSSH else { return }
        resettingSSH = true
        Task { @MainActor in
            defer { resettingSSH = false }
            do {
                try await resetSSHState()
                sshPermissions.resetAll()
                error = nil
            } catch { self.error = "Could not reset SSH hosts: \(error.localizedDescription)" }
        }
    }

    /// Chat mode's options and agents, counted in its header until opened.
    private var chatFold: Fold {
        let chat = TerminalRuntime.shared.chat
        // Every agent is on unless turned off here.
        return Fold(title: "Options", changed: chat.listedLaunches.filter { chat.disabledIntegrations.contains($0.key) }.count
                        + changed { [$0.chatSendWhileWorking, $0.chatAgentStart, $0.chatToolSteps] },
                    isExpanded: $agentsExpanded)
    }

    /// A card's options folded under its header, whose button opens them and counts those changed from a fresh
    /// install's, so a number says something here was set.
    struct Fold {
        let title: String
        /// How many options differ from their defaults; none shows no number.
        let changed: Int
        let isExpanded: Binding<Bool>
    }

    /// How many of the options `values` reads differ between the draft and the defaults.
    private func changed(_ values: (Preferences) -> [AnyHashable]) -> Int {
        zip(values(draft), values(Preferences())).filter { $0 != $1 }.count
    }

    /// A fold's options, opened under its row or card header: recessed into the page's color, so they read as that
    /// row's own rather than rows of their own. Opening and closing don't animate the layout (see the transition).
    private func foldedOptions<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 0, content: content)
            .padding(.horizontal, foldInset).padding(.vertical, 2)
            .background(Chrome.window, in: RoundedRectangle(cornerRadius: 6))
            .overlay { RoundedRectangle(cornerRadius: 6).strokeBorder(Chrome.border, lineWidth: 0.5) }
            // Out into the group's margin by as much as it pads its options, so their titles and controls line up
            // with the rows above.
            .padding(.horizontal, -foldInset)
            .padding(.bottom, 8)
            // The rows below move at once and the well fades in: rows sliding down over it would cross its text.
            .transition(.opacity.animation(.easeOut(duration: 0.15)))
    }

    /// How far a fold's well reaches into its group's 14-point margin, and pads its options by.
    private let foldInset: CGFloat = 8

    private func toggle(_ fold: Fold) {
        fold.isExpanded.wrappedValue.toggle()
    }

    private func foldButton(_ fold: Fold, card: String) -> some View {
        let open = fold.isExpanded.wrappedValue
        return Button { toggle(fold) } label: {
            HStack(spacing: 5) {
                Image(systemName: "slider.horizontal.3").font(.system(size: 11, weight: .medium))
                if fold.changed > 0 { Text("\(fold.changed)").font(typography, .caption).monospacedDigit() }
            }
            .foregroundStyle(open ? Chrome.ink : SettingsControlStyle.detail)
            .padding(.horizontal, 8).frame(height: 24)
            .background(open ? SettingsControlStyle.selected : SettingsControlStyle.fill, in: RoundedRectangle(cornerRadius: 6))
            .overlay { RoundedRectangle(cornerRadius: 6).strokeBorder(SettingsControlStyle.border, lineWidth: 0.5) }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).help(fold.title)
        .accessibilityLabel(fold.title).accessibilityValue(fold.changed > 0 ? "\(fold.changed) changed" : "")
        .accessibilityIdentifier("settings-options-\(card)")
    }

    /// An agent in Chat, on every machine: its switch, and how its hooks stand on this Mac (Hosts › This Mac installs
    /// or removes them there, which Set Up… opens).
    private func agentRow(_ launch: Api.ChatLaunch) -> some View {
        let chat = TerminalRuntime.shared.chat
        let on = chat.enabled && !chat.disabledIntegrations.contains(launch.key)
        let local = chat.localHooksAllowed(launch.key)
            ? SSHHostsSettings.status(chat.hookStatus(launch.key), install: chat.helperInstalls[launch.key], label: launch.label, missing: false)
            : chat.localHooks[launch.key] == false ? "off" : "not set up"
        return cardOption(launch.label, detail: on ? "this Mac: \(local)" : nil) {
            HStack(spacing: 10) {
                if on, chat.hookStatus(launch.key) != .ready {
                    Button("Set Up…") { SettingsNavigation.shared.hosts(SSHHostsSettings.localID) }
                        .buttonStyle(.plain).font(typography, .body).foregroundStyle(accent)
                        .help("Hosts › This Mac: install or remove \(launch.label)’s hooks on this Mac")
                        .accessibilityIdentifier("settings-agent-setup-\(launch.key)")
                }
                settingToggle("Use \(launch.label) in Chat", isOn: Binding(get: { !chat.disabledIntegrations.contains(launch.key) },
                                                                          set: { chat.setHelperIntegration(launch.key, enabled: $0) }), compact: true)
                    .accessibilityIdentifier("settings-agent-toggle-\(launch.key)")
            }
        }.accessibilityIdentifier("settings-agent-\(launch.key)")
    }

    private var chatEnabled: Binding<Bool> {
        Binding(get: { TerminalRuntime.shared.chat.enabled }, set: { TerminalRuntime.shared.chat.setEnabled($0) })
    }


    // MARK: Search

    /// The title bar's search field; ⌘F focuses it, Escape clears it.
    private var searchField: some View {
        HStack(spacing: 4) {
            TextField("Search", text: $query)
                .textFieldStyle(.roundedBorder).font(typography, .body)
                .frame(width: typography.expanded(130))
                .focused($typing, equals: .search)
                .onExitCommand { query = "" }
                .onSubmit { if let first = searchMatches.first { open(first) } }
                .accessibilityIdentifier("settings-search")
            Button("Search Settings") { typing = .search }
                .keyboardShortcut("f", modifiers: .command)
                .opacity(0).frame(width: 0, height: 0).accessibilityHidden(true)
        }
    }

    /// A setting Search finds: its label, where it is, other words for it, what opens it there (its fold), and the
    /// row to scroll to when it sits below the first screen.
    private struct Searchable {
        let title: String
        let tab: SettingsTab
        let place: String
        var words = ""
        var open: (() -> Void)?
        var anchor: SettingsAnchor?
    }

    /// Every row worth finding, by page, in the order they show.
    private var searchIndex: [Searchable] {
        let fold = { (flag: Binding<Bool>) in { flag.wrappedValue = true } }
        let font = fold($fontExpanded), size = fold($sizeExpanded), tabs = fold($tabsAndSpacesExpanded),
            security = fold($securityExpanded), transfer = fold($importExportExpanded), experiments = fold($experimentsExpanded),
            appearance = fold($appearanceExpanded), chat = fold($agentsExpanded),
            files = fold($filesOptionsExpanded), muxes = fold($multiplexersExpanded), notifications = fold($notificationsExpanded),
            helper = fold($remoteHelperExpanded), dictation = fold($dictationExpanded)
        return [
            Searchable(title: "Font", tab: .general, place: "Text", words: "terminal typeface family"),
            Searchable(title: "Chat font", tab: .general, place: "Text › Font", open: font),
            Searchable(title: "Interface font", tab: .general, place: "Text › Font", words: "sidebar tabs typeface", open: font),
            Searchable(title: "Ligatures", tab: .general, place: "Text › Font", open: font),
            Searchable(title: "Size", tab: .general, place: "Text", words: "font size points zoom"),
            Searchable(title: "Line spacing", tab: .general, place: "Text › Size", words: "line height", open: size),
            Searchable(title: "Cursor", tab: .general, place: "Text", words: "blinking block bar underline"),
            Searchable(title: "On launch", tab: .general, place: "Terminal › Tabs & spaces", words: "reopen spaces history restore start fresh session",
                       open: tabs),
            Searchable(title: "Starting folder", tab: .general, place: "Terminal › Tabs & spaces", words: "directory home", open: tabs),
            Searchable(title: "Shell", tab: .general, place: "Terminal › Tabs & spaces", words: "zsh bash fish login", open: tabs),
            Searchable(title: "Startup command", tab: .general, place: "Terminal › Tabs & spaces", words: "run tmux", open: tabs),
            Searchable(title: "Scrollback", tab: .general, place: "Terminal › Tabs & spaces", words: "history lines memory", open: tabs),
            Searchable(title: "Show git branch in spaces", tab: .general, place: "Terminal › Tabs & spaces", open: tabs),
            Searchable(title: "Show sidebar with one space", tab: .general, place: "Terminal › Tabs & spaces", open: tabs),
            Searchable(title: "Automatic tab names", tab: .general, place: "Terminal › Tabs & spaces", words: "title", open: tabs),
            Searchable(title: "Vertical tabs", tab: .general, place: "Terminal › Tabs & spaces", open: tabs),
            Searchable(title: "Bell", tab: .general, place: "Terminal › Tabs & spaces", words: "beep alert sound flash", open: tabs),
            Searchable(title: "Programs can copy", tab: .general, place: "Terminal › Security", words: "clipboard osc 52", open: security),
            Searchable(title: "Automatically approve unsafe pastes", tab: .general, place: "Terminal › Security", words: "paste", open: security),
            Searchable(title: "Secure keyboard entry", tab: .general, place: "Terminal › Security", words: "keystrokes password", open: security),
            Searchable(title: "Kitty graphics", tab: .general, place: "Terminal › Security", words: "images", open: security),
            Searchable(title: "Automatic updates", tab: .general, place: "Dispatch", words: "check for updates version download"),
            Searchable(title: "Import", tab: .general, place: "Dispatch › Import & export", words: "ghostty iterm2 terminal dispatch settings",
                       open: transfer, anchor: .importExport),
            Searchable(title: "Export settings", tab: .general, place: "Dispatch › Import & export", open: transfer, anchor: .importExport),
            Searchable(title: "Slow connection mode", tab: .general, place: "Dispatch › Experiments & troubleshooting", words: "experimental",
                       open: experiments, anchor: .experiments),
            Searchable(title: "Model sliders", tab: .general, place: "Dispatch › Experiments & troubleshooting",
                       words: "experimental chat picker tracks effort daybreak", open: experiments, anchor: .experiments),
            Searchable(title: "Diagnostics", tab: .general, place: "Dispatch › Experiments & troubleshooting", words: "logs",
                       open: experiments, anchor: .experiments),
            Searchable(title: "Reset Dispatch", tab: .general, place: "Dispatch › Experiments & troubleshooting", open: experiments,
                       anchor: .experiments),
            Searchable(title: "Follow system", tab: .theme, place: "Colors", words: "light dark appearance mode"),
            Searchable(title: "Space size", tab: .theme, place: "Colors › Appearance", words: "sidebar compact large", open: appearance),
            Searchable(title: "Terminal opacity", tab: .theme, place: "Colors › Appearance", words: "transparency translucent", open: appearance),
            Searchable(title: "Colorblind-friendly", tab: .theme, place: "Colors › Appearance", words: "color blindness vision", open: appearance),
            Searchable(title: "Improve text contrast", tab: .theme, place: "Colors › Appearance", open: appearance),
            Searchable(title: "Color-code remote hosts", tab: .theme, place: "Colors › Appearance", words: "host colors", open: appearance),
            Searchable(title: "Enable animations", tab: .theme, place: "Colors › Appearance", words: "reduce motion animation", open: appearance),
            Searchable(title: "Liquid Glass", tab: .theme, place: "Colors › Appearance", open: appearance),
            Searchable(title: "Color scheme", tab: .theme, place: "Theme", words: "theme palette surprise"),
            Searchable(title: "Your color schemes", tab: .theme, place: "Theme", words: "new add file custom maker"),
            Searchable(title: "Chat mode", tab: .features, place: "Features", words: "agents codex claude pi antigravity agy gemini hooks"),
            Searchable(title: "While the agent works", tab: .features, place: "Chat mode", words: "queue steer return", open: chat),
            Searchable(title: "Open agents in", tab: .features, place: "Chat mode", open: chat),
            Searchable(title: "Tool steps", tab: .features, place: "Chat mode", open: chat),
            Searchable(title: "Tmux & herdr", tab: .features, place: "Features", words: "multiplexer sessions spaces", open: muxes),
            Searchable(title: "Files", tab: .features, place: "Features", words: "browser preview git commits"),
            Searchable(title: "Git", tab: .features, place: "Files", words: "commits uncommitted changes diff", open: files),
            Searchable(title: "Drag and drop", tab: .features, place: "Files", open: files),
            Searchable(title: "Show hidden files", tab: .features, place: "Files", words: "dotfiles", open: files),
            Searchable(title: "Disable file previews", tab: .features, place: "Files", open: files),
            Searchable(title: "Notifications", tab: .features, place: "Features", words: "dock badge banner attention"),
            Searchable(title: "Sound", tab: .features, place: "Notifications", words: "attention", open: notifications),
            Searchable(title: "Display text content", tab: .features, place: "Notifications", open: notifications),
            Searchable(title: "Remote helper", tab: .features, place: "Features", words: "ssh upload"),
            Searchable(title: "Auto-confirm uploads", tab: .features, place: "Remote helper", words: "ssh new hosts", open: helper),
            Searchable(title: "Reconnect automatically", tab: .features, place: "Remote helper", words: "ssh", open: helper),
            Searchable(title: "Dictation", tab: .features, place: "Features", words: "voice microphone speech"),
            Searchable(title: "Engine", tab: .features, place: "Dictation", words: "whisper parakeet apple models", open: dictation),
            Searchable(title: "Navigate by voice", tab: .features, place: "Dictation", open: dictation),
            Searchable(title: "Wake words", tab: .features, place: "Dictation", open: dictation),
            Searchable(title: "Read replies aloud", tab: .features, place: "Dictation", words: "speech", open: dictation),
            Searchable(title: "Number keys", tab: .keyboard, place: "Keyboard", words: "spaces tabs splits digits modifiers shortcuts"),
            Searchable(title: "Prefix keys", tab: .keyboard, place: "Key bindings", words: "ctrl-b tmux"),
            Searchable(title: "Dictate", tab: .keyboard, place: "Key bindings", words: "voice key"),
            Searchable(title: "Option as Alt", tab: .keyboard, place: "Key bindings", words: "meta"),
            Searchable(title: "This Mac", tab: .hosts, place: "Hosts", words: "agent hooks install remove codex claude pi antigravity agy gemini",
                  open: { SettingsNavigation.shared.host = SSHHostsSettings.localID }),
            Searchable(title: "SSH hosts", tab: .hosts, place: "Hosts", words: "helper choices forget remove reset"),
            Searchable(title: "Safety overview", tab: .hosts, place: "Hosts", words: "decision history fingerprint export live helpers logins",
                       open: { safetyExpanded = true }),
        ]
    }

    private var searchMatches: [Searchable] {
        let words = query.lowercased().split(separator: " ").map(String.init)
        return searchIndex.filter { entry in
            let text = "\(entry.title) \(entry.place) \(entry.tab.rawValue) \(entry.words)".lowercased()
            return words.allSatisfy(text.contains)
        }
    }

    /// Opens the setting a search found, leaving the field: the page's keys are its again, not the search's.
    private func open(_ entry: Searchable) {
        query = ""
        if typing == .search { typing = nil }
        selectedTab = entry.tab
        entry.open?()
        scrollTarget = entry.anchor
    }

    /// General's fold for `anchor`, opened and scrolled to (Theme's Import… opens Import & export).
    private func open(_ anchor: SettingsAnchor) {
        selectedTab = .general
        switch anchor {
        case .importExport: importExportExpanded = true
        case .experiments: experimentsExpanded = true
        }
        scrollTarget = anchor
    }

    /// While searching, the page: each match with where it is; choosing one opens its page there.
    private var searchResults: some View {
        settingsGroup("Search") {
            let matches = searchMatches
            if matches.isEmpty {
                Text("No settings match “\(query)”.").font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 9)
            }
            ForEach(Array(matches.enumerated()), id: \.offset) { index, entry in
                if index > 0 { separator }
                Button { open(entry) } label: {
                    HStack {
                        Text(entry.title).foregroundStyle(Chrome.ink)
                        Spacer(minLength: 8)
                        Text("\(entry.tab.rawValue) › \(entry.place)").font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    }.padding(.vertical, 7).contentShape(Rectangle())
                        .hoverFill(RoundedRectangle(cornerRadius: 5), outset: 6)
                }.buttonStyle(.plain)
                    .accessibilityIdentifier("settings-search-result-\(index)")
            }
        }
    }

    /// A fresh install's settings with `current`'s machine answers: automatic updates and the setup sheet's record.
    static func restoredDefaults(keeping current: Preferences) -> Preferences {
        var defaults = Preferences()
        defaults.automaticUpdates = current.automaticUpdates
        defaults.setupShown = current.setupShown
        return defaults
    }

    /// What Restore All Defaults changes, as its confirmation says it.
    static let restoreDefaultsMessage = "Every page goes back to a fresh install’s settings. Chat and every agent turn on again, and their hooks are installed again on this Mac.\n\nKept: your color schemes, saved hosts, SSH choices and automatic updates."

    /// What Reset Dispatch on this Mac does, as its confirmation says it; `resetDispatch` does the rest it leaves unsaid.
    static let resetMessage = "Dispatch quits, deletes its settings, saved spaces, drafts, saved hosts and SSH choices, and removes its agent hooks and ~/.dispatch from this Mac. It then opens with the setup sheet.\n\nKept: your color schemes and dictation models. SSH hosts aren’t changed."

    /// Restore All Defaults, once confirmed: every setting but the machine's own answers (automatic updates and whether
    /// the setup sheet was shown), then Chat mode with every agent on and their hooks installed on this Mac again.
    private func restoreDefaults() {
        draft = Self.restoredDefaults(keeping: draft)
        keyError = nil
        customShell = nil
        startupDraft = nil
        TerminalRuntime.shared.chat.restoreDefaults()
    }

    private func settingsGroup<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        SettingsGroup(title: title, content: content)
    }

    /// A feature's card: its switch, if it has one, in the header, its options below; folded, they show once its button
    /// opens them.
    /// A link after a card's detail (Notifications' Open Settings).
    private struct DetailLink {
        let title: String
        let identifier: String
        let action: () -> Void
    }

    /// The running app's attention, never another workspace's (a test's Settings over its own workspace).
    private var attention: AttentionCoordinator? {
        TerminalRuntime.shared.workspace === workspace ? (NSApp.delegate as? AppDelegate)?.attention : nil
    }

    private func integrationCard<Options: View>(_ title: String, detail: String, detailWarning: Bool = false, detailLink: DetailLink? = nil,
                                                privacy: String? = nil, enabled: Binding<Bool>? = nil,
                                                fold: Fold? = nil, hasOptions: Bool = true,
                                                @ViewBuilder options: () -> Options) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                // A folded card's title opens it too.
                HStack(spacing: 0) {
                    VStack(alignment: .leading, spacing: 2) {
                        SettingsTitle(title: title, privacy: privacy).fontWeight(.semibold)
                            .foregroundStyle(SettingsControlStyle.selectedText)
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Text(detail).foregroundStyle(detailWarning ? Chrome.palette.warning : SettingsControlStyle.detail)
                                .fixedSize(horizontal: false, vertical: true)
                            if let detailLink {
                                // A link: it goes to System Settings, so it reads as one and takes the pointing hand.
                                Button(detailLink.title, action: detailLink.action).buttonStyle(.link)
                                    .accessibilityIdentifier(detailLink.identifier)
                            }
                        }.font(typography, .body)
                    }
                    Spacer(minLength: 0)
                }.contentShape(Rectangle()).onTapGesture { if let fold { toggle(fold) } }
                if let fold { foldButton(fold, card: title) }
                // A card without a switch keeps its place, so the option buttons line up.
                settingToggle(title, isOn: enabled ?? .constant(false))
                    .opacity(enabled == nil ? 0 : 1).allowsHitTesting(enabled != nil).accessibilityHidden(enabled == nil)
            }.padding(.horizontal, 14).padding(.vertical, 11)
            if hasOptions && fold?.isExpanded.wrappedValue != false {
                if fold != nil {
                    foldedOptions(options).padding(.horizontal, 14).disabled(enabled?.wrappedValue == false)
                } else {
                    separator
                    VStack(spacing: 0, content: options)
                        .padding(.horizontal, 14).padding(.top, 2).padding(.bottom, 4)
                        .disabled(enabled?.wrappedValue == false)
                }
            }
        }.background(Chrome.sidebar, in: RoundedRectangle(cornerRadius: 8))
            .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(Chrome.border) }
            .opacity(enabled?.wrappedValue == false ? 0.5 : 1)
    }

    /// A card's option: its detail beside the title, or below it (wrapping) for a longer one.
    private func cardOption<Control: View>(_ title: String, detail: String? = nil, detailBelow: Bool = false,
                                           privacy: String? = nil, info: String? = nil,
                                           @ViewBuilder control: () -> Control) -> some View {
        SettingsOption(title: title, detail: detail, detailBelow: detailBelow, privacy: privacy, info: info, control: control)
    }

    /// The commands whose sessions a multiplexer's switch opens as spaces, for the multiplexers Dispatch knows; the
    /// card's footer says what happens to the tab that started one.
    private func sessionDetail(_ name: String) -> String? {
        let commands = ["tmux": "tmux -CC or tmux -CC attach", "herdr": "herdr or herdr session attach"]
        return commands[name]
    }


    private var separator: some View { SettingsSeparator() }


    /// An indented row depends on the row above it.
    private func row<Control: View>(_ title: String, detail: String? = nil, indented: Bool = false, privacy: String? = nil,
                                    info: String? = nil, @ViewBuilder control: () -> Control) -> some View {
        SettingsRow(title: title, detail: detail, indented: indented, privacy: privacy, info: info, control: control)
    }

    /// After the vision changes, a scheme that isn't for it gives way (`ColorSchemes.conform`).
    private func conformSchemes(to vision: ColorVision) {
        ColorSchemes.conform(&draft, to: vision) { schemes.themes[$0] != nil }
    }


    private func dropdown(_ title: String, selection: Binding<String>, choices: [String],
                          fontName: ((String) -> String)? = nil,
                          fontScale: ((String) -> CGFloat)? = nil, checked: Set<String> = [],
                          previewFont: ((String, CGFloat) -> NSFont?)? = nil) -> some View {
        SettingsDropdown(title: title, selection: selection, choices: choices, fontName: fontName, fontScale: fontScale, checked: checked,
                         previewFont: previewFont)
            .frame(width: pickerWidth, height: typography.expanded(27))
    }

    /// A dropdown of an option's choices, by their titles.
    private func choice<Option: TitledChoice>(_ title: String, _ selection: Binding<Option>) -> some View {
        dropdown(title, selection: Binding(get: { selection.wrappedValue.title }, set: { picked in
            if let option = Option.allCases.first(where: { $0.title == picked }) { selection.wrappedValue = option }
        }), choices: Option.allCases.map(\.title))
    }

    private func settingToggle(_ title: String, isOn: Binding<Bool>, compact: Bool = false) -> some View {
        Toggle(title, isOn: isOn).labelsHidden().toggleStyle(SettingsSwitchStyle(title: title, compact: compact))
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        panel.directoryURL = URL(fileURLWithPath: draft.startingDirectory)
        if panel.runModal() == .OK, let url = panel.url { draft.startingDirectory = url.path }
    }

    private func save() {
        let old = store.values
        do {
            try TerminalRuntime.shared.apply(draft)
            do { try store.save(draft) }
            catch { try? TerminalRuntime.shared.apply(old); throw error }
            diagnostics.setEnabled(store.values.enableDiagnostics)
            (NSApp.delegate as? AppDelegate)?.applySidebarTheme(draft.resolvedSidebarTheme)
            workspace.defaultDirectory = draft.startingFolder
            error = store.error
        } catch { self.error = error.localizedDescription }
    }
}

/// Settings › Hosts › Safety overview, a card under the hosts as theirs is drawn: its title row (what is live and
/// recorded, in words) opens it. Then, by section, the helpers connected now and the logins with saved choices, the
/// choices in effect, what stays on this Mac, and the decision history with its fingerprint and Export….
struct SafetyOverviewCard: View {
    @Environment(\.appTypography) private var typography
    let workspace: Workspace
    let permissions: SSHIntegrationPermissions
    let preferences: Preferences
    @Binding var isExpanded: Bool
    private let history = SafetyHistory.shared
    @State private var snapshot: SafetySnapshot?
    @State private var failed = false
    @State private var exporting = false
    @State private var exportFailed = false

    var body: some View {
        let runtime = TerminalRuntime.shared
        let links = runtime.ssh.links.values.sorted { $0.scope.key < $1.scope.key }
        let saved = permissions.entries.values.sorted { $0.scope.key < $1.scope.key }
        VStack(alignment: .leading, spacing: 0) {
            Button { isExpanded.toggle() } label: {
                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Safety overview").fontWeight(.semibold).foregroundStyle(SettingsControlStyle.selectedText)
                        Text(summary(links: links.count, saved: saved.count))
                            .font(typography, .body).foregroundStyle(incomplete ? Chrome.palette.warning : SettingsControlStyle.detail)
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.right").font(AppFont.ui(size: 9, weight: .semibold))
                        .foregroundStyle(SettingsControlStyle.detail).rotationEffect(.degrees(isExpanded ? 90 : 0))
                }
                .padding(.horizontal, 14).padding(.vertical, 11).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("settings-safety-overview")
            if isExpanded {
                // Live state, read again every two seconds while open.
                TimelineView(.periodic(from: .now, by: 2)) { _ in
                    VStack(alignment: .leading, spacing: 0) {
                        section("Live helpers") {
                            if links.isEmpty { empty("none connected") }
                            ForEach(links.indices, id: \.self) { index in
                                item("\(links[index].scope.account)@\(links[index].scope.destination)", links[index].grant.accessSummary)
                            }
                        }
                        section("Saved logins") {
                            if saved.isEmpty { empty("none") }
                            ForEach(saved) { entry in
                                item("\(entry.scope.account)@\(entry.scope.destination)",
                                     !entry.grant.isCurrent ? "review required" : entry.unsupported == true ? "helper unavailable" : entry.grant.accessSummary,
                                     warning: !entry.grant.isCurrent)
                            }
                            note("SSH commands keep the account’s access. Turning the helper off leaves installed hooks and remote files in place.")
                        }
                        section("Choices in effect") {
                            item("Remote helper", !preferences.enableHostDetection ? "off for new connections"
                                 : preferences.autoGrantNewHosts ? "new hosts get the defaults" : "new hosts ask first")
                            item("Reconnect automatically", preferences.autoReconnectSSH ? "on" : "off")
                            item("Chat", runtime.chat.enabled ? "on" : "off")
                            item("Secure keyboard entry", preferences.secureKeyboardEntry ? "always" : "at password prompts")
                            item("Programs can copy", preferences.allowClipboardWrites ? "on" : "off")
                            item("Unsafe pastes", preferences.autoApproveUnsafePastes ? "approved automatically" : "ask first")
                            item("Notification previews", preferences.attentionTextContent ? "on" : "off")
                            item("Terminal output saved", preferences.restoreTerminalOutput ? "for the next launch" : "off")
                        }
                        section("On this Mac") {
                            item("Busy chats", "\(runtime.chat.sessions.values.filter(\.busy).count)")
                            item("Spaces", "\(workspace.spaces.count)")
                            item("Saved hosts", "\(workspace.hosts.records.keys.filter { $0 != .local }.count)")
                            note("Spaces, drafts and login choices can stay on disk. Remote sessions and queued work can outlive a tab.")
                        }
                        historySection
                    }
                    .padding(.bottom, 8)
                }
            }
        }
        .background(Chrome.sidebar, in: RoundedRectangle(cornerRadius: 8))
        .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(Chrome.border) }
        .task(id: history.revision) {
            do {
                let read = try await history.snapshot()
                if !Task.isCancelled { snapshot = read; failed = false }
            } catch { snapshot = nil; failed = true }
        }
    }

    private var incomplete: Bool { history.missed || failed }

    /// The title row's line: what is live, what is saved, what is recorded.
    private func summary(links: Int, saved: Int) -> String {
        func count(_ n: Int, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }
        let recorded = incomplete ? "history incomplete" : snapshot.map { count($0.lines.count, "recorded choice") } ?? "reading history…"
        return [count(links, "live helper"), count(saved, "saved login"), recorded].joined(separator: " · ")
    }

    private var historySection: some View {
        section("Decision history") {
            if incomplete {
                Text("History incomplete: Dispatch could not read, verify or save decisions.")
                    .font(typography, .body).foregroundStyle(Chrome.palette.warning)
                    .fixedSize(horizontal: false, vertical: true).padding(.vertical, 4)
            }
            if let snapshot {
                HStack(spacing: 12) {
                    Text("\(snapshot.lines.count) recent choices").font(typography, .label)
                    Text("record \(snapshot.number)").font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                    Spacer(minLength: 0)
                    if snapshot.number > 0 {
                        Button("Export…") { exporting = true }
                            .fileExporter(isPresented: $exporting, document: HistoryExport(snapshot), contentType: .plainText,
                                          defaultFilename: "dispatch-decisions.txt") { result in
                                if case .failure = result { exportFailed = true } else { exportFailed = false }
                            }
                            .help("Save the history as text, to check later with scripts/verify-safety-history.py")
                            .accessibilityIdentifier("settings-safety-export")
                    }
                }.padding(.vertical, 5)
                if snapshot.number > 0 {
                    Text(snapshot.head).font(typography.code(.caption)).foregroundStyle(SettingsControlStyle.detail)
                        .textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                        .help("The latest record’s fingerprint: keep it somewhere else to check later exports")
                        .accessibilityIdentifier("settings-safety-fingerprint")
                }
                if exportFailed { Text("Export failed.").font(typography, .body).foregroundStyle(Chrome.palette.warning) }
            }
            note("Up to 1,024 choices stay on this Mac. Keep the fingerprint separately to check later exports. A choice is recorded even when its delivery fails.")
        }
    }

    /// A section under a hairline: its caption, as the Hosts card's Other logins, then its rows.
    private func section<Content: View>(_ title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Rectangle().fill(Chrome.border).frame(height: 1)
            Text(title).font(typography, .caption).fontWeight(.semibold).foregroundStyle(SettingsControlStyle.detail)
                .padding(.top, 10).padding(.bottom, 3)
                .padding(.horizontal, 14)
            VStack(alignment: .leading, spacing: 0) { content() }.padding(.horizontal, 14).padding(.bottom, 6)
        }
    }

    /// A label and its value at the trailing edge, as System Settings' info rows.
    private func item(_ label: String, _ value: String, warning: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label).font(typography, .label).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 8)
            Text(value).font(typography, .body).foregroundStyle(warning ? Chrome.palette.warning : SettingsControlStyle.detail)
                .multilineTextAlignment(.trailing)
        }
        .padding(.vertical, 4)
        .textSelection(.enabled)
    }

    private func empty(_ text: String) -> some View {
        Text(text).font(typography, .body).foregroundStyle(SettingsControlStyle.detail).padding(.vertical, 4)
    }

    private func note(_ text: String) -> some View {
        Text(text).font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
            .fixedSize(horizontal: false, vertical: true).padding(.top, 4)
    }
}

struct SettingsSwitchStyle: ToggleStyle {
    let title: String
    var compact = false
    func makeBody(configuration: Configuration) -> some View {
        Button { configuration.isOn.toggle() } label: {
            Capsule().fill(configuration.isOn ? Chrome.accent : SettingsControlStyle.border)
                .overlay(alignment: configuration.isOn ? .trailing : .leading) {
                    Circle().fill(configuration.isOn ? .white : Chrome.muted)
                        .frame(width: compact ? 12 : 16, height: compact ? 12 : 16).padding(2)
                }
                .frame(width: compact ? 28 : 34, height: compact ? 16 : 20)
                .contentShape(Capsule())
        }.buttonStyle(.plain)
            .accessibilityLabel(title)
            .accessibilityValue(configuration.isOn ? "On" : "Off")
    }
}

private struct SettingsPageHeights: PreferenceKey {
    static let defaultValue: [String: CGFloat] = [:]
    static func reduce(value: inout [String: CGFloat], nextValue: () -> [String: CGFloat]) {
        value.merge(nextValue(), uniquingKeysWith: { _, new in new })
    }
}

@MainActor enum SettingsControlStyle {
    static var detail: Color { Chrome.palette.detail }
    static var fill: Color { Chrome.palette.control }
    static var border: Color { Chrome.palette.controlBorder }
    static var selected: Color { Chrome.palette.selectedControl }
    static var selectedText: Color { Chrome.ink }
}

/// Keep native slider input and accessibility with the mockup’s thin track and knob. Values snap to `step`; with
/// `stops`, each step is a choice, marked on the track and named by `describe` for VoiceOver.
private struct SettingsSlider: NSViewRepresentable {
    @Binding var value: Double
    let range: ClosedRange<Double>
    let step: Double
    let label: String
    let identifier: String
    /// A stepped picker's choices: marked on the track, the value read out by name.
    var stops = false
    var describe: ((Double) -> String)?
    func makeCoordinator() -> Coordinator { Coordinator(value: $value, step: step) }
    func makeNSView(context: Context) -> NSSlider {
        let slider = SteppedSlider()
        let cell = SliderCell()
        cell.stops = stops ? Int(((range.upperBound - range.lowerBound) / step).rounded()) + 1 : 0
        slider.cell = cell
        slider.minValue = range.lowerBound; slider.maxValue = range.upperBound
        slider.step = step
        slider.isContinuous = true
        slider.target = context.coordinator; slider.action = #selector(Coordinator.changed(_:))
        slider.setAccessibilityLabel(label)
        slider.setAccessibilityIdentifier(identifier)
        return slider
    }
    func updateNSView(_ slider: NSSlider, context: Context) {
        context.coordinator.value = $value
        // A saved size outside the mockup’s range stays intact until edited.
        slider.doubleValue = value
        slider.setAccessibilityValueDescription(describe?(value))
        slider.appearance = NSAppearance(named: Chrome.palette.isDark ? .darkAqua : .aqua)
        slider.needsDisplay = true
    }
    final class Coordinator: NSObject {
        var value: Binding<Double>
        let step: Double
        init(value: Binding<Double>, step: Double) { self.value = value; self.step = step }
        @objc func changed(_ slider: NSSlider) {
            let rounded = (slider.doubleValue / step).rounded() * step
            slider.doubleValue = rounded
            if value.wrappedValue != rounded { value.wrappedValue = rounded }
        }
    }
    final class SteppedSlider: NSSlider {
        var step = 1.0
        override func keyDown(with event: NSEvent) {
            if [123, 124, 125, 126].contains(event.keyCode) {
                doubleValue = min(maxValue, max(minValue, doubleValue + ([124, 126].contains(event.keyCode) ? step : -step)))
                sendAction(action, to: target)
            } else { super.keyDown(with: event) }
        }
    }
    final class SliderCell: NSSliderCell {
        /// Marks drawn along the track, one per choice; none for a continuous slider.
        var stops = 0
        override func barRect(flipped: Bool) -> NSRect {
            let bounds = controlView?.bounds ?? .zero
            return NSRect(x: bounds.minX + 7, y: bounds.midY - 1.5, width: max(0, bounds.width - 14), height: 3)
        }
        override func knobRect(flipped: Bool) -> NSRect {
            let bar = barRect(flipped: flipped)
            let fraction = min(1, max(0, (doubleValue - minValue) / (maxValue - minValue)))
            return NSRect(x: bar.minX + bar.width * fraction - 7, y: bar.midY - 7, width: 14, height: 14)
        }
        override func drawBar(inside rect: NSRect, flipped: Bool) {
            let bar = barRect(flipped: flipped)
            let filled = NSColor(srgbRed: 154/255, green: 154/255, blue: 162/255, alpha: 1)
            NSColor(SettingsControlStyle.border).setFill()
            NSBezierPath(roundedRect: bar, xRadius: 1.5, yRadius: 1.5).fill()
            let knob = knobRect(flipped: flipped).midX
            var fill = bar
            fill.size.width = max(0, knob - bar.minX)
            filled.setFill()
            NSBezierPath(roundedRect: fill, xRadius: 1.5, yRadius: 1.5).fill()
            // Each choice a dot on the track, filled up to the knob.
            guard stops > 1 else { return }
            for index in 0..<stops {
                let x = bar.minX + bar.width * CGFloat(index) / CGFloat(stops - 1)
                (x <= knob + 0.5 ? filled : NSColor(SettingsControlStyle.border)).setFill()
                NSBezierPath(ovalIn: NSRect(x: x - 3, y: bar.midY - 3, width: 6, height: 6)).fill()
            }
        }
        override func drawKnob(_ knobRect: NSRect) {
            NSGraphicsContext.saveGraphicsState()
            let shadow = NSShadow(); shadow.shadowColor = NSColor.black.withAlphaComponent(0.6)
            shadow.shadowBlurRadius = 3; shadow.shadowOffset = NSSize(width: 0, height: -1); shadow.set()
            NSColor(SettingsControlStyle.selectedText).setFill()
            NSBezierPath(ovalIn: knobRect).fill()
            NSGraphicsContext.restoreGraphicsState()
        }
    }
}

struct SettingsDropdown: NSViewRepresentable {
    /// A choice that draws as the menu's separator line.
    static let separator = ""
    /// A choice that draws as a section header (a title that can't be chosen) above the choices after it.
    static func header(_ title: String) -> String { "\u{1}" + title }
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.appTypography) private var typography
    let title: String
    @Binding var selection: String
    let choices: [String]
    let fontName: ((String) -> String)?
    let fontScale: ((String) -> CGFloat)?
    /// Items that are switches rather than choices, drawn checked: choosing one reaches `selection`, which toggles it
    /// and leaves the chosen item selected.
    var checked: Set<String> = []
    /// An item's face when it can't be found by name (the system font's designs), tried before `fontName`.
    var previewFont: ((String, CGFloat) -> NSFont?)? = nil
    func makeCoordinator() -> Coordinator { Coordinator(selection: $selection) }
    /// The width it is given, never the longest menu item's: a long theme or profile name truncates instead of
    /// spilling over the control beside it.
    func sizeThatFits(_ proposal: ProposedViewSize, nsView: NSPopUpButton, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? 180, height: proposal.height ?? 27)
    }

    func makeNSView(context: Context) -> NSPopUpButton {
        let button = PopupButton(frame: .zero, pullsDown: false)
        button.cell = PopupCell(textCell: "", pullsDown: false)
        button.target = context.coordinator; button.action = #selector(Coordinator.changed(_:))
        button.font = AppFont.native(size: typography.size(.label))
        return button
    }
    func updateNSView(_ button: NSPopUpButton, context: Context) {
        button.isEnabled = isEnabled
        button.appearance = NSAppearance(named: Chrome.palette.isDark ? .darkAqua : .aqua)
        button.font = AppFont.native(size: typography.size(.label))
        button.needsDisplay = true
        context.coordinator.selection = $selection
        let items = choices.contains(selection) ? choices : choices + [selection]
        let titles = items.map { $0.hasPrefix("\u{1}") ? String($0.dropFirst()) : $0 }
        if button.itemTitles != titles || button.itemArray.map(\.isSectionHeader) != items.map({ $0.hasPrefix("\u{1}") }) {
            button.removeAllItems()
            for (title, shown) in zip(items, titles) {
                if title == Self.separator { button.menu?.addItem(.separator()) }
                else if title.hasPrefix("\u{1}") { button.menu?.addItem(.sectionHeader(title: shown)) }
                else { button.addItem(withTitle: title) }
            }
        }
        if let fontName {
            for item in button.itemArray where !item.isSeparatorItem && !item.isSectionHeader {
                let size = typography.size(offset: -0.5) * (fontScale?(item.title) ?? 1)
                let name = fontName(item.title)
                let font = previewFont?(item.title, size)
                    ?? NSFontManager.shared.font(withFamily: name, traits: [], weight: 5, size: size)
                    ?? NSFont(name: name, size: size)
                    ?? .monospacedSystemFont(ofSize: size, weight: .regular)
                item.attributedTitle = NSAttributedString(string: item.title, attributes: [.font: font])
            }
        }
        // By index: a header may share a choice's title.
        button.selectItem(at: button.itemArray.firstIndex { $0.title == selection && !$0.isSectionHeader } ?? -1)
        for item in button.itemArray where item.title != selection { item.state = checked.contains(item.title) ? .on : .off }
        button.setAccessibilityLabel(title)
        button.setAccessibilityIdentifier("settings-dropdown-\(title)")
    }
    final class Coordinator: NSObject {
        var selection: Binding<String>
        init(selection: Binding<String>) { self.selection = selection }
        @objc func changed(_ sender: NSPopUpButton) {
            if let title = sender.selectedItem?.title { selection.wrappedValue = title }
        }
    }
    final class PopupButton: NSPopUpButton {
        // Native popup sizing otherwise uses the longest menu item and spills
        // outside the fixed-width field when the theme list contains long names.
        override var intrinsicContentSize: NSSize { NSSize(width: 180, height: 27) }
    }
    final class PopupCell: NSPopUpButtonCell {
        override func draw(withFrame cellFrame: NSRect, in controlView: NSView) {
            let rect = cellFrame.insetBy(dx: 0.5, dy: 0.5)
            let shape = NSBezierPath(roundedRect: rect, xRadius: 5, yRadius: 5)
            NSColor(SettingsControlStyle.fill).setFill(); shape.fill()
            NSColor(SettingsControlStyle.border).setStroke(); shape.lineWidth = 1; shape.stroke()
            let paragraph = NSMutableParagraphStyle(); paragraph.lineBreakMode = .byTruncatingTail
            let previewTitle = selectedItem?.attributedTitle
            let previewFont = previewTitle.flatMap {
                $0.length > 0 ? $0.attribute(.font, at: 0, effectiveRange: nil) as? NSFont : nil
            }
            let attributes: [NSAttributedString.Key: Any] = [
                .font: previewFont ?? font ?? AppFont.native(size: 12),
                .foregroundColor: NSColor(Chrome.ink), .paragraphStyle: paragraph
            ]
            let label = title as NSString
            let height = label.size(withAttributes: attributes).height
            label.draw(in: NSRect(x: rect.minX + 9, y: rect.midY - height / 2,
                                 width: max(0, rect.width - 32), height: height), withAttributes: attributes)
            let arrow = NSBezierPath()
            let x = rect.maxX - 13, y = rect.midY
            let direction: CGFloat = controlView.isFlipped ? 1 : -1
            arrow.move(to: NSPoint(x: x - 3, y: y - 2 * direction))
            arrow.line(to: NSPoint(x: x + 3, y: y - 2 * direction))
            arrow.line(to: NSPoint(x: x, y: y + 2 * direction)); arrow.close()
            NSColor(Chrome.palette.detail).setFill(); arrow.fill()
        }
    }
}

/// The bundled terminal color schemes sorted by their background: dark ones, light ones, and those that read as either
/// (no background, or one near the middle), which both pickers offer below the rest.
struct ColorSchemes {
    var dark: [String] = [], light: [String] = [], either: [String] = []
    /// Each light or dark scheme's section in its picker.
    var groups: [String: SchemeGroup] = [:]
    /// The user's own (CustomThemes), listed first.
    var custom: [CustomThemes.Entry] = []
    /// Every listed scheme's colors, bundled and yours, by name: the gallery draws each in them.
    var themes: [String: TerminalTheme] = [:]
    /// The bundled schemes' problems (SchemeAudit), for those that have some: the gallery marks them.
    var problems: [String: [String]] = [:]

    /// The bundled schemes made for color blindness, by vision, light first: listed only in that colorblind mode.
    static let colorblind = ColorVision.bundledSchemes

    /// Who a scheme is for: a bundled colorblind scheme's vision, or the vision a made scheme's recipe (or an edited one's
    /// file) names.
    static func vision(of name: String) -> ColorVision {
        if let bundled = colorblind.first(where: { $0.value.light.contains(name) || $0.value.dark.contains(name) }) {
            return bundled.key
        }
        // A made one's recipe names it; an edited one keeps the mode it was edited in.
        let theme = CustomThemes.theme(named: name)
        return theme.flatMap(ThemeRecipe.init(theme:))?.vision ?? theme.flatMap(ThemeEditorView.vision(in:)) ?? .typical
    }

    /// After the vision changes, a scheme that isn't for it gives way: to the vision's own light or dark scheme, or,
    /// leaving colorblind mode, to the schemes chosen before it (kept in `typicalTheme` and `typicalLightTheme` while it
    /// is on) where they still `exist`, else to Dispatch.
    static func conform(_ draft: inout Preferences, to vision: ColorVision, exist: (String) -> Bool) {
        if vision == .typical {
            func previous(_ name: String?) -> String {
                name.flatMap { $0 == "Default" || (exist($0) && Self.vision(of: $0) == .typical) ? $0 : nil } ?? "Default"
            }
            if Self.vision(of: draft.lightTheme) != vision { draft.lightTheme = previous(draft.typicalLightTheme) }
            if Self.vision(of: draft.theme) != vision { draft.theme = previous(draft.typicalTheme) }
            draft.typicalTheme = nil; draft.typicalLightTheme = nil
            return
        }
        // The typical pair is kept once, when colorblind mode starts: moving between its kinds keeps it.
        if draft.typicalTheme == nil, Self.vision(of: draft.theme) == .typical { draft.typicalTheme = draft.theme }
        if draft.typicalLightTheme == nil, Self.vision(of: draft.lightTheme) == .typical { draft.typicalLightTheme = draft.lightTheme }
        let pair = colorblind[vision]
        if Self.vision(of: draft.lightTheme) != vision { draft.lightTheme = pair?.light.first ?? "Default" }
        if Self.vision(of: draft.theme) != vision { draft.theme = pair?.dark.first ?? "Default" }
    }

    /// Only the schemes for `vision`: colorblind modes list their own schemes; typical vision lists none of them.
    func filtered(for vision: ColorVision) -> ColorSchemes {
        var schemes = self
        let made = Dictionary(custom.map { ($0.name, Self.vision(of: $0.name)) }, uniquingKeysWith: { first, _ in first })
        schemes.custom = custom.filter { made[$0.name] == vision }
        if let own = Self.colorblind[vision] {
            schemes.light = light.filter(own.light.contains)
            schemes.dark = dark.filter(own.dark.contains)
            schemes.either = []
        } else {
            let all = Set(Self.colorblind.values.flatMap { $0.light + $0.dark })
            schemes.light = light.filter { !all.contains($0) }
            schemes.dark = dark.filter { !all.contains($0) }
        }
        return schemes
    }

    init() {}

    init(directory: URL, custom: [CustomThemes.Entry] = CustomThemes.list()) {
        self.custom = custom
        for entry in custom { themes[entry.name] = CustomThemes.theme(named: entry.name) }
        let names = ((try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? [])
            .filter { !$0.hasPrefix(".") && $0 != "Default" }
            // By the name shown (Solarized Dark under S, not its file's iTerm2).
            .sorted { SchemeGroup.title($0).localizedStandardCompare(SchemeGroup.title($1)) == .orderedAscending }
        for name in names {
            let text = (try? String(contentsOf: directory.appendingPathComponent(name), encoding: .utf8)) ?? ""
            themes[name] = TerminalTheme(text: text)
            if case let found = SchemeAudit.problems(name: name, theme: text), !found.isEmpty { problems[name] = found }
            if SchemeGroup.bothSides.contains(name) {
                (light, dark) = (light + [name], dark + [name])
                groups[name] = .fun
                continue
            }
            switch Self.side(text) {
            case true?:
                light.append(name)
                groups[name] = Self.group(name, theme: text, light: true)
            case false?:
                dark.append(name)
                groups[name] = Self.group(name, theme: text, light: false)
            case nil: either.append(name)
            }
        }
    }

    /// true: light, false: dark, nil: either. A background darker than its text and well below the middle is dark;
    /// lighter than its text and well above it, light.
    static func side(_ theme: String) -> Bool? {
        TerminalTheme.parse(theme).side
    }

    /// A light or dark scheme's `SchemeGroup`, from its background and palette colors 1 to 6 (red to cyan).
    static func group(_ name: String, theme: String, light: Bool) -> SchemeGroup {
        let parsed = TerminalTheme.parse(theme)
        return SchemeGroup.of(name, background: parsed.hasBackground ? parsed.theme.background.components : (0, 0, 0),
                              accents: parsed.theme.palette[1...6].compactMap { $0?.components }, light: light)
    }
}
