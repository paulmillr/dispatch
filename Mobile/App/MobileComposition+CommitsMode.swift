import DispatchCore
import SwiftUI

extension MobileComposition {
    /// The Files segment's Commits mode (`FilesModeSlot`): the log under the capsule, where a commit unfolds in place
    /// (`CommitsLog.pick`), its bar (branch, count, search, filters), and a file's code, beside the log or in a sheet: a
    /// commit's (`revision`, `path`, a rename's old path in `detail`), or without a revision an uncommitted one (`path`, the
    /// area in `detail`).
    func installCommitsMode(_ slot: inout FilesModeSlot) {
        let commits = commits, workingTree = workingTree, gitFacts = gitFacts, tabs = tabs
        func uncommitted(_ tab: TabRef) -> UncommittedContext? {
            Self.uncommittedContext(tab, store: workingTree, gitFacts: gitFacts, tabs: tabs)
        }
        func file(_ tab: TabRef, _ route: FilesRoute) -> AnyView {
            let reading = tabs.reading(tab)
            guard let path = route.path else { return AnyView(FilesModePlaceholder(mode: .commits)) }
            if let revision = route.revision {
                return AnyView(CommitFileScreen(log: commits.log(tab), hash: revision, path: path, oldPath: route.detail,
                                                queries: commits.queries(tab), reading: reading))
            }
            guard let context = uncommitted(tab) else { return AnyView(FilesModePlaceholder(mode: .commits)) }
            return AnyView(UncommittedFileScreen(context: context, path: path, area: route.uncommittedArea, reading: reading))
        }
        slot.body = { context in
            AnyView(CommitsListView(log: commits.log(context.tab.ref), context: context, queries: commits.queries(context.tab.ref),
                                    changes: uncommitted(context.tab.ref)))
        }
        slot.bar = { context in AnyView(CommitsBar(log: commits.log(context.tab.ref), context: context)) }
        slot.pane = { tab, route in file(tab, route) }
        slot.siblings = { tab, route in
            // As the commit's list has them.
            @MainActor func ordered(_ files: [GitChange]) -> [GitChange] { GitFilePreview.listed(files, all: commits.existing(tab)?.listsAll == true) }
            guard let revision = route.revision else {
                return ordered(uncommitted(tab)?.changes.status.map(UncommittedFiles.listed) ?? []).map(FilesRoute.uncommittedFile)
            }
            guard case .loaded(let detail)? = commits.existing(tab)?.detail(revision) else { return [route] }
            return ordered(detail.files).map { FilesRoute(mode: .commits, path: $0.path, revision: revision, detail: $0.oldPath) }
        }
    }

    /// The uncommitted changes' view of a tab, from its facts; nil outside a repository.
    static func uncommittedContext(_ tab: TabRef, store: MobileWorkingTree, gitFacts: SpaceGitFacts,
                                   tabs: MobileTabs) -> UncommittedContext? {
        guard let facts = gitFacts.facts(SpaceGitFacts.Key(host: tab.host, key: tab.key)), let root = facts.root else { return nil }
        let host = tabs.workspace(tab.host)?.host
        return UncommittedContext(store: store, place: WorkingTreePlace(host: tab.host, root: root), tab: tab,
                                  host: host?.name ?? "", branch: facts.branch,
                                  offline: host.map { MobileFilesAvailability($0).isOffline } ?? false)
    }

    /// Where the Commits mode reads: the tab's repository (`SpaceGitFacts`) through the host's git part when its grant
    /// has `git.read`, the working tree's changes through `WorkingTreeReader.helper`; in Debug's Spaces sample the
    /// mockup's repository (`CommitsFixture.sample`) and working tree (`WorkingTreeSample`).
    func wireCommits(sample: Bool) {
        let gitFacts = gitFacts, tabs = tabs
        tabs.pickCommit = { [commits] tab, id in commits.log(tab).pick(id) }
        #if DEBUG
        if sample {
            workingTree.reader = { _ in WorkingTreeSample.reader }
            let fixture = CommitsFixture.sample()
            commits.queries = { ref in
                let root = gitFacts.facts(SpaceGitFacts.Key(host: ref.host, key: ref.key))?.root
                return root.map { CommitsQueries(source: fixture, root: $0, host: tabs.workspace(ref.host)?.host.name ?? "", reading: fixture.reading) }
            }
            return
        }
        #endif
        if feedsTabs { workingTree.reader = { id in gitFacts.route(id).map(WorkingTreeReader.helper) } }
        commits.queries = { ref in
            guard let root = gitFacts.facts(SpaceGitFacts.Key(host: ref.host, key: ref.key))?.root,
                  let route = gitFacts.route(ref.host) else { return nil }
            let host = tabs.workspace(ref.host)?.host.name ?? "the host"
            return CommitsQueries(source: HelperMobileFilesSource(route: route, host: host), root: root, host: host)
        }
    }
}
