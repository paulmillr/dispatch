import AppKit

/// Resolve numbered navigation by physical key so shifted symbols and keyboard
/// layouts keep selecting the expected tab, pane, or space.
final class ApplicationMenu: NSMenu {
    static let digitKeyCodes: [UInt16] = [18, 19, 20, 21, 23, 22, 26, 28, 25]
    /// The digit chords of Settings › Keyboard (⇧⌘1…9 spaces, ⌘1…9 tabs, ⌃1…4, ⌃6 and ⌃8 layouts by default) and
    /// ⌃⇥ / ⌃⇧⇥ cycling tabs; a focused terminal yields these to the app instead of sending them to the shell.
    @MainActor static func claimsShortcut(keyCode: UInt16, modifiers: NSEvent.ModifierFlags,
                                          groups: KeyGroups = KeyGroupsStore.shared.current) -> Bool {
        let flags = modifiers.intersection(KeyGroups.modifierMask)
        // An unbound group (no modifiers) claims nothing: its digits are typing.
        return (digitKeyCodes.contains(keyCode) && [groups.spaces, groups.tabs, groups.splits].contains { !$0.isEmpty && $0 == flags })
            || (keyCode == 48 && (flags == .control || flags == [.control, .shift]))
    }

    /// The digits (with `modifiers`, ⌃ by default) that Mission Control's enabled "Switch to Desktop N"
    /// shortcuts (symbolic hot keys 118…126: [character, key code, modifiers]; no value means the default ⌃N)
    /// take before Dispatch sees them.
    static func desktopShortcutConflicts(_ hotKeys: [String: Any]? = UserDefaults(suiteName: "com.apple.symbolichotkeys")?
        .dictionary(forKey: "AppleSymbolicHotKeys"), modifiers: NSEvent.ModifierFlags = .control) -> [Int] {
        let control = Int(NSEvent.ModifierFlags.control.rawValue)
        return (118...126).compactMap { id -> Int? in
            guard let entry = hotKeys?[String(id)] as? [String: Any], (entry["enabled"] as? Bool) == true else { return nil }
            let parameters = (entry["value"] as? [String: Any])?["parameters"] as? [Int]
                ?? [65535, Int(digitKeyCodes[id - 118]), control]
            guard parameters.count == 3,
                  NSEvent.ModifierFlags(rawValue: UInt(clamping: parameters[2])).intersection(KeyGroups.modifierMask) == modifiers,
                  let index = digitKeyCodes.firstIndex(of: UInt16(clamping: parameters[1])) else { return nil }
            return index + 1
        }
    }
    private let navigationHandler: @MainActor @Sendable (UInt16, NSEvent.ModifierFlags) -> Bool?

    init(navigationHandler: @escaping @MainActor @Sendable (UInt16, NSEvent.ModifierFlags) -> Bool?) {
        self.navigationHandler = navigationHandler
        super.init(title: "")
    }

    required init(coder: NSCoder) { fatalError("init(coder:) is unsupported") }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // AppKit dispatches menu key events on the main thread; NSMenu's
        // Objective-C declaration does not carry that actor annotation.
        let keyCode = event.keyCode
        let modifiers = event.modifierFlags
        if MainActor.assumeIsolated({
            (NSApp.keyWindow?.firstResponder as? ChatEditorTextView)?
                .reservesMultilineShortcut(keyCode: keyCode, modifiers: modifiers) == true
        }) { return false }
        let handler = navigationHandler
        if let handled = MainActor.assumeIsolated({ handler(keyCode, modifiers) }) { return handled }
        return super.performKeyEquivalent(with: event)
    }
}

extension AppDelegate {
    func buildMenus() {
        let main = ApplicationMenu { [weak self] keyCode, modifiers in
            self?.handleNavigationKey(keyCode: keyCode, modifiers: modifiers)
        }
        func menu(_ title: String) -> NSMenu {
            let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            let result = NSMenu(title: title); item.submenu = result; main.addItem(item); return result
        }
        func add(_ menu: NSMenu, _ title: String, _ action: Selector, _ key: String = "", _ modifiers: NSEvent.ModifierFlags = [.command], target: AnyObject? = nil, tag: Int = 0, hidden: Bool = false) {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
            item.keyEquivalentModifierMask = modifiers
            item.target = target
            item.tag = tag
            item.isHidden = hidden
            item.allowsKeyEquivalentWhenHidden = hidden
            menu.addItem(item)
        }
        let app = menu("Dispatch")
        add(app, "About Dispatch", #selector(showAbout), target: self)
        add(app, "Check for Updates…", #selector(checkForUpdates), target: self)
        app.addItem(.separator())
        add(app, "Settings…", #selector(showSettings), ",", target: self)
        app.addItem(.separator())
        // Services on a terminal's selection (TerminalView is a services requestor): Search With, Open man Page, ….
        let services = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        services.submenu = NSMenu(title: "Services")
        app.addItem(services)
        NSApp.servicesMenu = services.submenu
        NSApp.registerServicesMenuSendTypes([.string], returnTypes: [])
        app.addItem(.separator())
        add(app, "Hide Dispatch", #selector(NSApplication.hide(_:)), "h", target: NSApp)
        add(app, "Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option], target: NSApp)
        add(app, "Show All", #selector(NSApplication.unhideAllApplications(_:)), target: NSApp)
        app.addItem(.separator())
        add(app, "Quit Dispatch", #selector(NSApplication.terminate(_:)), "q", target: NSApp)
        let file = menu("File")
        add(file, "New Space", #selector(newSpace), "n", target: self)
        add(file, "New Local Space", #selector(newLocalSpace), "N", [.command, .shift], target: self)
        add(file, "New Tab", #selector(newTab), "t", target: self)
        file.addItem(.separator())
        // The file edited in Files.
        add(file, "Save", #selector(saveEditedFile), "s", target: self)
        file.addItem(.separator())
        add(file, "Rename Space…", #selector(renameSpace), target: self)
        add(file, "Rename Tab…", #selector(renameTab), target: self)
        file.addItem(.separator())
        add(file, "Close Tab", #selector(closeCurrentTab), "w", target: self)
        // In a tmux space this item is Detach Space (validateMenuItem): one item, not a second "Detach Session".
        add(file, "Close Space", #selector(closeCurrentSpace), "W", [.command, .shift], target: self)
        let edit = menu("Edit")
        add(edit, "Undo", Selector(("undo:")), "z")
        add(edit, "Redo", Selector(("redo:")), "z", [.command, .shift])
        edit.addItem(.separator())
        add(edit, "Cut", #selector(NSText.cut(_:)), "x")
        add(edit, "Copy", #selector(NSText.copy(_:)), "c")
        add(edit, "Paste", #selector(NSText.paste(_:)), "v")
        add(edit, "Select All", #selector(NSText.selectAll(_:)), "a")
        edit.addItem(.separator())
        add(edit, "Find…", #selector(findInContent), "f", target: self)
        add(edit, "Find Next", #selector(findNext), "g", target: self)
        add(edit, "Find Previous", #selector(findPrevious), "G", [.command, .shift], target: self)
        edit.addItem(.separator())
        add(edit, "Clear Screen", #selector(clearScreen), "k", target: self)
        let view = menu("View")
        add(view, "Increase Font Size", #selector(increaseFontSize), "+", target: self)
        add(view, "Increase Font Size", #selector(increaseFontSize), "=", target: self, hidden: true)
        add(view, "Increase Font Size", #selector(increaseFontSize), "+", [.command, .shift], target: self, hidden: true)
        add(view, "Decrease Font Size", #selector(decreaseFontSize), "-", target: self)
        add(view, "Reset Font Size", #selector(resetFontSize), "0", target: self)
        view.addItem(.separator())
        add(view, "Toggle Sidebar", #selector(toggleSidebar), "s", [.control, .command], target: self)
        add(view, "Toggle Sidebar", #selector(toggleSidebar), "\\", target: self, hidden: true)
        for (index, preset) in LayoutPreset.allCases.enumerated() {
            add(view, preset.title, #selector(applyLayout(_:)), preset.shortcutKey ?? "", [], target: self, tag: index)
        }
        view.addItem(.separator())
        add(view, "Switch Terminal / Chat", #selector(toggleChat), "C", [.command, .shift], target: self)
        add(view, "Switch Terminal / Files", #selector(toggleFiles), "F", [.command, .shift], target: self)
        // Files on a git tab from any mode (F5b); the tag is the FilesTab's index.
        add(view, "Commits", #selector(openFilesTab(_:)), "L", [.command, .shift], target: self, tag: 1)
        // ⌃⌘1…4: the tab's modes, as the mode button's menu lists them (Terminal, Chat, Files, Commits), from any mode.
        // Their keys yield to a Settings › Keyboard group that takes ⌃⌘ digits (applyKeyGroups). ⌃⌘4 reaches what Commits
        // above names, so the menu does not list it twice.
        add(view, "Terminal", #selector(showMode(_:)), "1", [.control, .command], target: self, tag: 0)
        add(view, "Chat", #selector(showMode(_:)), "2", [.control, .command], target: self, tag: 1)
        add(view, "Files", #selector(showMode(_:)), "3", [.control, .command], target: self, tag: 2)
        add(view, "Commits", #selector(showMode(_:)), "4", [.control, .command], target: self, tag: 3, hidden: true)
        // Its title follows the pane (validateMenuItem); ⌥⌘P reaches it only while files shows. ⇧⌘P is left alone: the
        // space search's test holds the menu to ⌘P only.
        add(view, "Show One View", #selector(togglePreview), "P", [.command, .option], target: self)
        add(view, "Split Right", #selector(splitColumns), "d", target: self)
        add(view, "Split Down", #selector(splitRows), "D", [.command, .shift], target: self)
        add(view, "Merge Panes", #selector(mergePanes), target: self)
        add(view, "Move Tab to Next Pane", #selector(moveTabToNextPane), target: self)
        view.addItem(.separator())
        add(view, "Enter Full Screen", #selector(NSWindow.toggleFullScreen(_:)), "f", [.command, .control])
        let navigate = menu("Navigate")
        add(navigate, "Search Spaces", #selector(focusSpaceSearch), "p", target: self)
        add(navigate, "Focus Sidebar", #selector(focusSidebar), "s", [.command, .option], target: self)
        navigate.addItem(.separator())
        add(navigate, "Next Attention", #selector(nextAttention), "j", target: self)
        add(navigate, "Previous Attention", #selector(previousAttention), "J", [.command, .shift], target: self)
        navigate.addItem(.separator())
        // Their keys follow Settings › Keyboard (applyKeyGroups).
        add(navigate, "Previous Space", #selector(previousSpace), "[", target: self)
        add(navigate, "Next Space", #selector(nextSpace), "]", target: self)
        navigate.addItem(.separator())
        add(navigate, "Previous Tab", #selector(previousTab), "[", target: self)
        add(navigate, "Next Tab", #selector(nextTab), "]", target: self)
        add(navigate, "Previous Pane", #selector(previousPane), "[", KeyGroups.paneStep, target: self)
        add(navigate, "Next Pane", #selector(nextPane), "]", KeyGroups.paneStep, target: self)
        navigate.addItem(.separator())
        for number in 1...9 {
            add(navigate, number == 9 ? "Last Space" : "Space \(number)", #selector(selectSpace(_:)), String(number), [], target: self, tag: number - 1)
        }
        navigate.addItem(.separator())
        for number in 1...9 {
            add(navigate, "Tab \(number)", #selector(selectNumberedItem(_:)), String(number), [], target: self, tag: number - 1)
        }
        let windows = menu("Window")
        add(windows, "Minimize", #selector(NSWindow.performMiniaturize(_:)), "m")
        add(windows, "Zoom", #selector(NSWindow.performZoom(_:)))
        windows.addItem(.separator())
        // Dispatch has one window: closing it detaches every space and quits, as its close button does; ⌘W is the tab's.
        add(windows, "Close Window and Quit", #selector(closeMainWindow), "w", [.command, .option], target: self)
        windows.addItem(.separator())
        add(windows, "Bring All to Front", #selector(NSApplication.arrangeInFront(_:)), target: NSApp)
        NSApp.windowsMenu = windows
        let help = menu("Help")
        add(help, "Keyboard Shortcuts", #selector(showKeyboardShortcuts), "/", target: self)
        help.addItem(.separator())
        add(help, "Dispatch on GitHub", #selector(openProjectPage), target: self)
        add(help, "Report an Issue", #selector(reportIssue), target: self)
        NSApp.helpMenu = help
        // Chat › the composer's actions, after View (AppDelegate+ChatMenu.swift).
        ChatMenu.add(to: main, after: view)
        NSApp.mainMenu = main
        applyKeyGroups(settings.values.keyGroups)
    }

    /// Settings › Keyboard' modifiers on the numbered Space, Tab and layout items, and on stepping through spaces and tabs
    /// with [ and ] (KeyGroups.steps); an item whose chord is taken has none.
    func applyKeyGroups(_ groups: KeyGroups) {
        let steps = groups.steps
        func digit(_ item: NSMenuItem, _ modifiers: NSEvent.ModifierFlags, key: String) {
            // An unbound group's items have no key, so its digits keep typing.
            item.keyEquivalent = modifiers.isEmpty ? "" : key
            item.keyEquivalentModifierMask = modifiers
        }
        func step(_ item: NSMenuItem, _ modifiers: NSEvent.ModifierFlags?, next: Bool) {
            // With ⇧ the key is the shifted bracket, the character AppKit matches.
            let shifted = modifiers?.contains(.shift) == true
            item.keyEquivalent = modifiers == nil ? "" : next ? (shifted ? "}" : "]") : (shifted ? "{" : "[")
            item.keyEquivalentModifierMask = modifiers ?? []
        }
        for item in NSApp.mainMenu?.items.compactMap(\.submenu).flatMap(\.items) ?? [] {
            switch item.action {
            case #selector(selectSpace(_:)): digit(item, groups.spaces, key: String(item.tag + 1))
            case #selector(selectNumberedItem(_:)): digit(item, groups.tabs, key: String(item.tag + 1))
            case #selector(applyLayout(_:)): digit(item, groups.splits, key: LayoutPreset.allCases[item.tag].shortcutKey ?? "")
            case #selector(previousSpace): step(item, steps.spaces, next: false)
            case #selector(nextSpace): step(item, steps.spaces, next: true)
            case #selector(previousTab): step(item, steps.tabs, next: false)
            case #selector(nextTab): step(item, steps.tabs, next: true)
            case #selector(showMode(_:)): digit(item, Self.modeModifiers(groups) ?? [], key: String(item.tag + 1))
            default: break
            }
        }
    }

    /// ⌃⌘ for the modes' digits, or nil while a Settings › Keyboard group already uses ⌃⌘ for its own.
    static func modeModifiers(_ groups: KeyGroups) -> NSEvent.ModifierFlags? {
        let modifiers: NSEvent.ModifierFlags = [.control, .command]
        return [groups.spaces, groups.tabs, groups.splits, groups.messages].contains(modifiers) ? nil : modifiers
    }

    @objc func closeMainWindow() { window?.performClose(nil) }
    static let projectPage = URL(string: "https://github.com/paulmillr/dispatch")!
    @objc func openProjectPage() { NSWorkspace.shared.open(Self.projectPage) }
    @objc func reportIssue() { NSWorkspace.shared.open(Self.projectPage.appendingPathComponent("issues/new")) }

    /// A layout from its key: applied, or a beep and a note saying what it needs.
    func applyLayoutOrExplain(_ preset: LayoutPreset) {
        if let reason = workspace.layoutRefusal(preset) { return WindowNotes.shared.show(reason) }
        if !workspace.applyLayout(preset) { NSSound.beep() }
    }

    @objc func increaseFontSize() { setFontSize(settings.values.fontSize + 1) }
    @objc func findInContent() {
        guard let id = workspace.activeSurfaceID else { return }
        let runtime = TerminalRuntime.shared, session = runtime.chat.session(for: id)
        // The files view's filter field takes it, or its preview's find while the preview has focus.
        if let files = runtime.files.existing(id), files.visible { files.findRequest = System.uuid() }
        else if session.showChat { session.search.open() }
        else { runtime.views[id]?.performBindingAction("start_search") }
    }
    @objc func findNext() {
        guard let id = workspace.activeSurfaceID else { return }
        let session = TerminalRuntime.shared.chat.session(for: id)
        (session.showChat ? session.search : session.terminalSearch).move(1)
    }
    @objc func clearScreen() {
        guard let id = workspace.activeSurfaceID else { return }
        _ = TerminalRuntime.shared.views[id]?.performBindingAction("clear_screen")
    }
    @objc func findPrevious() {
        guard let id = workspace.activeSurfaceID else { return }
        let session = TerminalRuntime.shared.chat.session(for: id)
        (session.showChat ? session.search : session.terminalSearch).move(-1)
    }
    @objc func decreaseFontSize() { setFontSize(settings.values.fontSize - 1) }
    @objc func resetFontSize() { setFontSize(Preferences().fontSize) }

    private func setFontSize(_ size: Double) {
        let old = settings.values
        var next = old
        next.fontSize = min(32, max(8, size))
        guard next != old else { return }
        do {
            try TerminalRuntime.shared.apply(next)
            do { try settings.save(next) }
            catch { try? TerminalRuntime.shared.apply(old); throw error }
        } catch {
            settings.error = error.localizedDescription
            NSApp.presentError(error)
        }
    }

    func handleNavigationKey(keyCode: UInt16, modifiers flags: NSEvent.ModifierFlags) -> Bool? {
        let modifiers = flags.intersection(KeyGroups.modifierMask), groups = settings.values.keyGroups
        // Claimed even when there is nothing to select, so these chords never reach a shell.
        if keyCode == 48 && (modifiers == .control || modifiers == [.control, .shift]) {
            guard NSApp.keyWindow === window else { return nil }
            workspace.cycleTab(modifiers.contains(.shift) ? -1 : 1)
            return true
        }
        guard let index = ApplicationMenu.digitKeyCodes.firstIndex(of: keyCode) else { return nil }
        // Unbound groups (no modifiers) never match: plain digits are typing.
        if !groups.spaces.isEmpty, modifiers == groups.spaces {
            guard NSApp.keyWindow === window else { return nil }
            workspace.selectSpace(at: index)
            return true
        }
        // Layouts (⌃1…4, 6, 8 by default) are always taken here; one that does not fit (too few tabs, no room) says why.
        if !groups.splits.isEmpty, modifiers == groups.splits, let preset = LayoutPreset.shortcut(keyCode: keyCode) {
            guard NSApp.keyWindow === window else { return nil }
            applyLayoutOrExplain(preset)
            return true
        }
        // Chat's quick messages (⌥⌘1…9 by default), only while the focused pane shows Chat: elsewhere the chord is its own.
        if !groups.messages.isEmpty, modifiers == groups.messages {
            guard NSApp.keyWindow === window, let id = workspace.activeSurfaceID, !runtime.chat.quickMessages.isEmpty,
                  runtime.files.existing(id)?.visible != true else { return nil }
            let session = runtime.chat.session(for: id)
            guard session.showChat else { return nil }
            if !runtime.chat.sendQuickMessage(at: index, to: session) { NSSound.beep() }
            return true
        }
        guard !groups.tabs.isEmpty, modifiers == groups.tabs else { return nil }
        guard NSApp.keyWindow === window else { return false }
        // With splits, the digits past the panes are typing.
        guard workspace.current?.usesPaneShortcuts != true || index < 4 else { return nil }
        workspace.selectNumberedItem(at: index)
        return true
    }
}
