import SwiftUI

/// What the iPad's sidebar takes of the window: the column, its rail (`PadRail`), or nothing.
enum PadSidebarForm: Hashable { case full, rail, hidden }

/// The iPad split's sidebar (`MobileRoot`): its button folds it to the rail and back (held, it hides it), and the app's
/// Toggle Sidebar command (⌃⌘S, `MobileCommands`) hides it so the tab takes the window, and shows it again. An iPad
/// keeps the tab the window shows and the sidebar's form across launches, as iPadOS's own split views come back as they were left.
extension SpacesNavigator {
    /// The window shows a tab beside the sidebar (`MobileSplit`), so the sidebar can give it the window. The shell
    /// hides it on an iPad only (`sidebarHides`).
    var canToggleSidebar: Bool { split && splitPath.tab.map { model.tab($0) != nil } == true }

    /// The sidebar is out of the way now: only ever while a tab is shown beside it.
    var sidebarIsHidden: Bool { canToggleSidebar && sidebarHidden }

    /// The sidebar as the state has it: whole wherever it cannot give way.
    var sidebarForm: PadSidebarForm { !canToggleSidebar ? .full : sidebarHidden ? .hidden : sidebarRail ? .rail : .full }

    /// Hides the sidebar so the tab takes the window, or shows it again as it was, whole or the rail.
    func toggleSidebar() {
        slideSidebar { sidebarHidden.toggle() }
    }

    /// Folds the sidebar to its rail (`PadRail`), or unfolds it.
    func foldSidebar(_ rail: Bool) {
        guard sidebarForm != (rail ? .rail : .full) else { return }
        slideSidebar {
            sidebarRail = rail
            sidebarHidden = false
            // The rail has no Edit: its Done would be out of reach.
            if rail { editing = false }
        }
    }

    /// The state changes at once; the drawn form (`sidebarDrawnForm`) follows it with the slide on the next turn, after
    /// the tab took its wider width in an update of its own: changed in the slide's animated update the width animated
    /// too (a resize every frame), and keeping it out with a transaction kept the slide's offset out as well (the tab
    /// jumped while the sidebar slid). The tab narrows again once the slide ends, unanimated.
    private func slideSidebar(_ change: () -> Void) {
        guard canToggleSidebar else { return }
        if !sidebarSliding {
            sidebarDrawnForm = sidebarForm
            sidebarSlideForms = [sidebarForm]
        }
        change()
        sidebarSlideForms.insert(sidebarForm)
        sidebarSlides += 1
        let slide = sidebarSlides
        sidebarSliding = true
        DispatchQueue.main.async { [weak self] in
            guard let self, self.sidebarSlides == slide else { return }
            withAnimation(.smooth(duration: Self.sidebarSlide)) {
                self.sidebarDrawnForm = self.sidebarForm
            } completion: { [weak self] in
                guard let self, self.sidebarSlides == slide else { return }
                self.sidebarSliding = false
            }
        }
    }

    /// How the sidebar is drawn (`MobileRoot`): during a slide its animated form, else the state's.
    var sidebarShownForm: PadSidebarForm { sidebarSliding ? sidebarDrawnForm : sidebarForm }

    /// The sidebar comes back (⌘1, ⌘2, a section chosen): with the slide, as the button brings it. `whole`: the rail
    /// unfolds too (it has the spaces alone: Agents, or a screen pushed in the sidebar, needs the column).
    func showSidebar(whole: Bool = false) {
        if whole, sidebarRail, canToggleSidebar {
            foldSidebar(false)
        } else if sidebarIsHidden {
            toggleSidebar()
        } else {
            sidebarHidden = false
        }
    }

    /// New space from the sidebar's footer or the rail's "+": on the shown space's host, else the most recent one's.
    func newSpaceFromSidebar() {
        newSpace = NewSpaceRequest(host: shownSpace?.host ?? model.recentSpace?.ref.host)
    }

    /// The slide's length: the detail column keeps its wider width for it (`MobileRoot`), as the Mac's split does.
    static let sidebarSlide = 0.3

    static let shownTabKey = "tabs.shownTab", sidebarHiddenKey = "tabs.sidebarHidden",
               sidebarRailKey = "tabs.sidebarRail", shownModeKey = "tabs.shownMode",
               repositoriesKey = "tabs.repositories"

    /// The most tabs whose repository is kept (`rememberRepository`).
    static let repositoriesKept = 64

    /// A tab's folder is (or is not) a git repository: kept for the next launch's first frame (`MobileTabs.knownRepositories`).
    func rememberRepository(_ ref: TabRef, _ repository: Bool) {
        let key = MobileTabs.repositoryKey(ref)
        guard model.knownRepositories[key] != repository else { return }
        model.knownRepositories[key] = repository
        guard sidebarHides, let memory else { return }
        var kept = memory.dictionary(forKey: Self.repositoriesKey) as? [String: Bool] ?? [:]
        kept[key] = repository
        if kept.count > Self.repositoriesKept { kept = [key: repository] }
        memory.set(kept, forKey: Self.repositoriesKey)
    }

    /// The launch's window on an iPad (`MobileRoot`, before its first frame): the split shows the tab it showed last
    /// time on the mode it showed (`PadMode`), with the sidebar as the user left it and the panes beside it
    /// (`restorePanes`), if the host's cached topology still has that tab. Once a launch.
    func restoreSplit(splits: Bool) {
        guard !sidebarHides else { return }
        // Read before anything changes: each change keeps the state as it is then, the single pane first.
        let panes = memory?.data(forKey: Self.panesKey)
        let tab = memory?.data(forKey: Self.shownTabKey).flatMap { try? JSONDecoder().decode(TabRef.self, from: $0) }
        let hidden = memory?.bool(forKey: Self.sidebarHiddenKey) ?? false
        let rail = memory?.bool(forKey: Self.sidebarRailKey) ?? false
        let mode = memory?.string(forKey: Self.shownModeKey).flatMap(PadMode.init(saved:))
        if let kept = memory?.dictionary(forKey: Self.repositoriesKey) as? [String: Bool] {
            model.knownRepositories.merge(kept) { current, _ in current }
        }
        sidebarHides = true
        split = splits
        // Kept whatever the window shows now: the next tab beside the sidebar finds it as it was left.
        if rail { sidebarRail = true }
        // A window that stacks (Slide Over, a third) opens on the tab bar, as the phone does.
        guard splits, path.isEmpty, let tab, model.tab(tab) != nil else { return }
        // Commits only where the tab's folder was a repository last time: else Files, never a frame of a mode the
        // strip cannot offer.
        if let mode {
            model.setMode(mode == .commits && model.knownRepositories[MobileTabs.repositoryKey(tab)] != true ? .files : mode, for: tab)
        }
        path = [.tab(tab)]
        restorePanes(panes, showing: tab)
        sidebarHidden = hidden
    }

    /// Keeps what `restoreSplit` brings back: the tab on screen (the detail column's, or the stack's top screen), its
    /// mode, the sidebar's state and the panes. Only on an iPad (the phone opens on the tab bar).
    func rememberSplit() {
        guard sidebarHides, let memory else { return }
        let tab = split ? splitPath.tab : path.last?.tab
        if let tab, let data = try? JSONEncoder().encode(tab) {
            if memory.data(forKey: Self.shownTabKey) != data { memory.set(data, forKey: Self.shownTabKey) }
        } else if memory.object(forKey: Self.shownTabKey) != nil {
            memory.removeObject(forKey: Self.shownTabKey)
        }
        let mode = tab.flatMap(model.tab).map { model.chosenMode($0).rawValue }
        if memory.string(forKey: Self.shownModeKey) != mode { memory.set(mode, forKey: Self.shownModeKey) }
        if memory.bool(forKey: Self.sidebarHiddenKey) != sidebarHidden { memory.set(sidebarHidden, forKey: Self.sidebarHiddenKey) }
        if memory.bool(forKey: Self.sidebarRailKey) != sidebarRail { memory.set(sidebarRail, forKey: Self.sidebarRailKey) }
        let panes = keptPanes
        if memory.data(forKey: Self.panesKey) != panes {
            if let panes { memory.set(panes, forKey: Self.panesKey) } else { memory.removeObject(forKey: Self.panesKey) }
        }
    }
}
