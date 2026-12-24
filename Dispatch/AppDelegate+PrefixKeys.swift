import AppKit

extension AppDelegate {
    /// A tmux space answers its server's session table (defaults until the helper reads it); a native space tmux's
    /// defaults, as far as Settings lets them.
    func prefixTable(for surface: UUID) -> PrefixTable? {
        guard let space = workspace.spaces.first(where: { $0.tabs.contains { $0.surfaceIDs.contains(surface) } }) else { return nil }
        let scope = settings.values.prefixKeys
        guard space.structured else { return scope == .all ? PrefixTable.tmuxDefaults : nil }
        guard scope != .off, let helper = workspace.helper(space),
              space.backend.flatMap({ helper.multiplexer(of: $0) }) == "tmux" else { return nil }
        if let node = space.node, let server = helper.prefixTable(session: node) { return server }
        return PrefixTable.tmuxDefaults
    }

    /// A server binding Dispatch cannot run as tmux would (a program, a size, a target, tmux's own client UI): the
    /// sequence ends there, refused, rather than running something else.
    func rejectPrefix(_ command: String, surface: UUID) {
        let table = prefixTable(for: surface)
        let key = table?.rejected.first { $0.value == command }?.key
        let sequence = [table?.prefix.symbol, key?.symbol].compactMap { $0 }.joined(separator: " ")
        WindowNotes.shared.show("\(sequence.isEmpty ? "This key" : sequence) runs “\(command)”, which Dispatch can't run.")
    }

    /// tmux sends no key-table-change event, so read it after every ended sequence for the next one.
    func refreshPrefixTable(_ surface: UUID) {
        guard let space = workspace.spaces.first(where: { $0.tabs.contains { $0.surfaceIDs.contains(surface) } }),
              let node = space.node, let helper = workspace.helper(space),
              space.backend.flatMap({ helper.multiplexer(of: $0) }) == "tmux" else { return }
        helper.readPrefixTable(session: node)
    }

    /// Runs a binding through the menu action it names, keeping that action's safety rules.
    func performPrefix(_ action: PrefixAction, surface: UUID) {
        let space = workspace.current
        switch action {
        case .renameSpace: renameSpace()
        case .previousSpace: previousSpace()
        case .nextSpace: nextSpace()
        case .searchSpaces: focusSpaceSearch()
        case .newTab: newTab()
        case .closeTab: closeCurrentTab()
        case .renameTab: renameTab()
        case .previousTab: previousTab()
        case .nextTab: nextTab()
        case .selectWindow(let index):
            // A tmux window index is the server's, in this terminal's session (base-index, gaps): the server selects it.
            // A tab still being created (no terminal yet) has no server window to go from.
            if let space = workspace.spaces.first(where: { $0.tabs.contains { $0.surfaceIDs.contains(surface) } }),
               let helper = workspace.helper(space), space.structured,
               space.backend.flatMap({ helper.multiplexer(of: $0) }) == "tmux" {
                if let node = space.tabs.first(where: { $0.surfaceIDs.contains(surface) })?.terminal {
                    helper.selectWindow(node, index: index)
                }
            } else if index > 0 {
                // A native space numbers its tabs as the Tabs number keys do.
                workspace.selectNumberedItem(at: index - 1)
            }
        case .splitRight: splitColumns()
        case .splitDown: splitRows()
        case .closePane:
            guard let tab = workspace.activeTab else { return }
            closeTab(tab.id)
        case .breakPane: movePaneToNewSpace(surface)
        case .nextPane: nextPane()
        case .nextLayout:
            guard let space else { return }
            let presets = LayoutPreset.allCases, start = space.preset.flatMap(presets.firstIndex(of:)) ?? -1
            if let next = (1...presets.count).lazy.map({ presets[(start + $0) % presets.count] })
                .first(where: { self.workspace.canApplyLayout($0, in: space) }) { workspace.applyLayout(next) }
        case .layout(let preset):
            applyLayoutOrExplain(preset)
        // The multiplexer's own command, run on the server of the focused terminal (old app: tmux commands).
        case .tmux(let command):
            if let tab = workspace.spaces.flatMap(\.tabs).first(where: { $0.surfaceIDs.contains(surface) }), let node = tab.terminal {
                workspace.helper(containing: tab.id)?.command(node, command)
            }
        case .nextAttention: nextAttention()
        case .previousAttention: previousAttention()
        case .detach:
            // Native spaces have no server to detach from.
            detachCurrent()
        case .find: findInContent()
        case .scrollPageUp: _ = TerminalRuntime.shared.views[surface]?.performBindingAction("scroll_page_up")
        case .paste: TerminalRuntime.shared.views[surface]?.paste(nil)
        case .shortcuts: showKeyboardShortcuts()
        }
    }
}
