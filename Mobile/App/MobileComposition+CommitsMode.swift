import SwiftUI

extension MobileComposition {
    /// The Files segment's Commits mode (`FilesModeSlot`, H3): the log under the capsule, its bar (branch, count, search,
    /// filters), and the screens it pushes: a commit (C2, `FilesRoute.revision`) and a commit's file (`path`, a rename's
    /// old path in `detail`); without a revision the uncommitted changes (`FilesRoute.uncommitted`) and their files (`path`,
    /// the area in `detail`), shown as a commit and its files are.
    func installCommitsMode(_ slot: inout FilesModeSlot) {
        let commits = commits, workingTree = workingTree, gitFacts = gitFacts, tabs = tabs
        func uncommitted(_ tab: TabRef) -> UncommittedContext? {
            Self.uncommittedContext(tab, store: workingTree, gitFacts: gitFacts, tabs: tabs)
        }
        slot.body = { context in
            AnyView(CommitsListView(log: commits.log(context.tab.ref), context: context, queries: commits.queries(context.tab.ref)))
        }
        slot.bar = { context in AnyView(CommitsBar(log: commits.log(context.tab.ref), context: context)) }
        slot.destination = { tab, route in
            if route.isUncommitted {
                guard let context = uncommitted(tab) else { return AnyView(FilesModePlaceholder(mode: .commits)) }
                if let path = route.path {
                    return AnyView(UncommittedFileScreen(context: context, path: path, area: route.uncommittedArea))
                }
                return AnyView(UncommittedDetailScreen(context: context))
            }
            let log = commits.log(tab)
            guard let revision = route.revision else { return AnyView(FilesModePlaceholder(mode: .commits)) }
            if let path = route.path {
                return AnyView(CommitFileScreen(log: log, hash: revision, path: path, oldPath: route.detail,
                                                queries: commits.queries(tab)))
            }
            return AnyView(CommitDetailScreen(log: log, tab: tab, hash: revision, queries: commits.queries(tab)))
        }
        // The iPad: a commit, or the uncommitted changes, in the pane beside the log (`PadListPane`), with its own header.
        slot.pane = { tab, route in
            if route.isUncommitted {
                guard let context = uncommitted(tab) else { return AnyView(FilesModePlaceholder(mode: .commits)) }
                return AnyView(UncommittedDetailScreen(context: context, pane: true))
            }
            guard let revision = route.revision else { return AnyView(FilesModePlaceholder(mode: .commits)) }
            return AnyView(CommitDetailScreen(log: commits.log(tab), tab: tab, hash: revision, queries: commits.queries(tab),
                                              pane: true))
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
