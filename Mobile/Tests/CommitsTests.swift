import DispatchCore
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The Commits mode (docs/ios.md, Files): the host's git part on the route, the log page by page with its filters, the
/// graph's lanes and the sections, a commit's files, signature and diffs, and the list with a commit unfolded in it. The repositories
/// are real ones on the live fixture's host (scripts/commits_fixture.py: `web` is the mockup's, `linear-450`,
/// `linear-3000`, `empty`); git runs there, so what the app asks is the git part's typed items (spec "Protocol"), not
/// argument lists.
@MainActor
final class CommitsTests: RecordedCase {
    /// The fixture repositories' clock (scripts/commits_fixture.py NOW).
    private let now = Date(timeIntervalSince1970: 1_790_000_000)

    private func queries(_ repository: String, capabilities: [String] = TestSupport.reading) async throws -> CommitsQueries {
        let host = try await TestSupport.open(capabilities: capabilities)
        let work = try await TestSupport.work()
        return CommitsQueries(source: HelperMobileFilesSource(route: host.route, host: "mba2"), root: work + "/" + repository, host: "mba2")
    }

    private func log(_ repository: String) async throws -> CommitsLog {
        let log = CommitsLog()
        log.attach(try await queries(repository))
        return log
    }

    /// A commit of the read log by its subject.
    private func find(_ log: CommitsLog, _ subject: String) throws -> String {
        try XCTUnwrap(log.commits.first { $0.subject == subject }, subject).hash
    }

    // MARK: Commands

    /// Only a hash reaches git where a commit is asked (`GitCommands.checked`, which GitQueries applies). The argument
    /// lists themselves are the helper's git part's now (its items are typed: spec "Protocol").






    // MARK: The log

    func testTheLogLoadsPageByPageToTheEnd() async throws {
        let log = try await log("linear-450")
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded)
        XCTAssertEqual(log.commits.count, 200)
        XCTAssertFalse(log.exhausted)
        XCTAssertEqual(log.commits.first?.subject, "Change 450")
        XCTAssertEqual(log.head, log.commits.first?.hash)
        XCTAssertFalse(log.uncommitted)
        log.more()
        try await TestSupport.eventually { log.commits.count == 400 && !log.loadingMore }
        log.more()
        try await TestSupport.eventually { log.commits.count == 450 && log.exhausted }
        XCTAssertEqual(log.commits.map(\.subject), (1...450).reversed().map { "Change \($0)" }, "each commit once, newest first")
        log.more()
        XCTAssertFalse(log.loadingMore, "nothing follows the last page")
        XCTAssertEqual(log.commits.filter { $0.signature == .ssh }.count, 150, "the raw headers name the signed ones")
    }

    /// A refresh with the same refs and HEAD keeps the pages; a moved ref starts them over.
    func testARefreshReadsThePagesAgainOnlyWhenTheRefsMoved() async throws {
        let log = try await log("web")
        await log.refresh()
        XCTAssertEqual(log.commits.count, 12)
        XCTAssertTrue(log.exhausted)
        try await TestSupport.eventually { log.uncommitted }
        let rows = log.commits
        await log.refresh()
        XCTAssertEqual(log.commits, rows, "the refs and HEAD stayed: the same pages")
        let head = log.commits.first
        XCTAssertEqual(head?.refs.first, GitRef(name: "dark-mode", kind: .branch, current: true))
        XCTAssertTrue(log.commits.contains { $0.refs.contains(GitRef(name: "origin/main", kind: .remote, current: false)) },
                      "for-each-ref tells a remote branch from a local one")
        XCTAssertTrue(log.commits.contains { $0.refs.contains(GitRef(name: "v1.4.0", kind: .tag, current: false)) })
    }






































    /// Signed only over pages without a signed commit: the list keeps asking by itself for `automaticPages`, then
    /// waits for Load more, which asks again; nothing claims "no match" while pages remain.
    func testAFilterAppliedHereStopsAfterItsAutomaticPages() async throws {
        let log = try await log("linear-3000")
        await log.refresh()
        log.signedOnly = true
        XCTAssertTrue(log.filteredHere)
        XCTAssertTrue(log.shown.isEmpty)
        XCTAssertFalse(log.exhausted)
        for page in 1...CommitsLog.automaticPages {
            log.more()
            try await TestSupport.eventually { log.commits.count == 200 * (page + 1) && !log.loadingMore }
        }
        XCTAssertTrue(log.paused)
        log.more()
        XCTAssertFalse(log.loadingMore, "no further page by itself")
        log.more(automatic: false)
        XCTAssertTrue(log.loadingMore, "Load more asks")
        try await TestSupport.eventually { log.commits.count == 1400 && !log.loadingMore }
        XCTAssertFalse(log.paused, "and starts the count again")
        log.signedOnly = false
        log.more()
        XCTAssertTrue(log.loadingMore, "without a filter applied here the end always asks")
    }

    /// While pages remain, an empty filtered list is still the list: its end says "Looking further…" (or Load more), not
    /// "No matching commits".
    func testAnEmptyFilteredListKeepsLooking() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let log = try await log("linear-3000")
        await log.refresh()
        log.signedOnly = true
        let context = try context()
        let (window, host) = try show(CommitsListView(log: log, context: context, queries: log.queries),
                                      size: CGSize(width: 402, height: 874))
        defer { window.isHidden = true }
        try await TestSupport.eventually(timeout: .seconds(10)) {
            accessibilityElements(host.view).contains { $0.accessibilityLabel == "Load more" }
        }
        let labels = accessibilityElements(host.view).compactMap(\.accessibilityLabel)
        XCTAssertFalse(labels.contains("No matching commits"), "\(labels)")
        XCTAssertEqual(log.commits.count, 200 * (CommitsLog.automaticPages + 1), "it read its automatic pages and stopped")
        XCTAssertTrue(labels.contains { $0.hasPrefix("No matches in the 1") && $0.hasSuffix("200 commits read so far") }, "\(labels)")
    }

    // MARK: The graph

    /// H3: the current branch's first-parent chain is green and keeps lane 0, the merged branch runs amber in lane 1 from
    /// the merge down to where it forked, and every row it passes is indented one lane.
    /// The merged branch has a lane of its own beside main's, and the list draws as many as it has room for.
    func testTheGraphLanesTheMergedBranch() async throws {
        let log = try await log("web")
        await log.refresh()
        XCTAssertEqual([300, 402, 834, 899].map { CommitsListView.lanes($0) }, [2, 4, 5, 5])
        XCTAssertEqual(CommitsListView.lanes(900), GitGraph.maxLanes)
        let graph = log.graph(maxLanes: CommitsListView.lanes(402)), rows = log.history.commits.compactMap { graph.rows[$0.hash] }
        XCTAssertEqual(graph.lanes, 2)
        XCTAssertEqual(graph.rows[GitHistory.uncommitted]?.lines, [GitGraph.Line(kind: .out, from: 0, to: 0, current: true)])
        XCTAssertEqual(rows.map(\.lane), [0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0])
        XCTAssertEqual(rows.map(\.current), [true, true, true, true, false, false, true, true, true, true, true, true])
        XCTAssertTrue(rows[3].lines.contains(GitGraph.Line(kind: .out, from: 0, to: 1, current: false)), "the merge forks")
        XCTAssertTrue(rows[7].lines.contains(GitGraph.Line(kind: .into, from: 1, to: 0, current: false)), "and joins at the base")
        // A search's rows do not follow parent to child: one straight line.
        log.signedOnly = true
        XCTAssertEqual(log.graph(maxLanes: 4), CommitsGraph())
    }

    /// Main's commits stand under its name, a release's own commit is its tag's heading, and a filter is one list.
    func testTheHistoryIsInSections() async throws {
        let log = try await log("web")
        await log.refresh()
        func words() -> [String] {
            log.history.rows(uncommitted: log.uncommitted && !log.filtered).map {
                switch $0 {
                case .uncommitted: "-"
                case .heading(let heading, _, _): "[\(([heading.trunk].compactMap { $0 } + heading.tags).joined(separator: " "))]"
                case .commit(let commit, let trunk, let release, _): (release ? "release " : trunk ? "main " : "") + commit.short
                }
            }
        }
        try await TestSupport.eventually { log.uncommitted }
        let shorts = log.commits.map(\.short)
        XCTAssertEqual(words(), ["-", shorts[0], shorts[1], shorts[2], "[main]", "main " + shorts[3], "main " + shorts[4], "main " + shorts[5],
                                 "[]", "release " + shorts[6]] + shorts[7...].map { "main " + $0 })
        log.signedOnly = true
        XCTAssertFalse(words().contains { $0.hasPrefix("[") || $0 == "-" })
    }

    /// A history rewritten in the middle (a force-push) with the same ends lays the graph out again.
    func testTheGraphFollowsAChangeInTheMiddle() {
        // Five commits in a line, newest first.
        let hashes = (0..<5).map { String(format: "%040x", $0 + 1) }
        var commits = (0..<5).map { index in
            GitCommit(hash: hashes[index], parents: index + 1 < 5 ? [hashes[index + 1]] : [], subject: "", body: "",
                      author: "Alex Rivera", email: "alex@example.com", date: now, refs: [])
        }
        let cache = CommitsGraphCache()
        let before = cache.graph(commits, head: commits[0].hash, uncommitted: false, maxLanes: 4)
        // The middle commit now also merges a side commit loaded further down.
        commits[2].parents.append(commits[4].hash)
        let after = cache.graph(commits, head: commits[0].hash, uncommitted: false, maxLanes: 4)
        XCTAssertNotEqual(before, after)
        XCTAssertNotEqual(CommitsGraphCache.fingerprint(commits), CommitsGraphCache.fingerprint(Array(commits.reversed())))
    }

    // MARK: The unfolded commit

    /// The sample's repository in process, for what a real host answers too fast to see.
    private func sample() -> (log: CommitsLog, fixture: CommitsFixture) {
        let fixture = CommitsFixture.sample(now: now), log = CommitsLog()
        log.attach(CommitsQueries(source: fixture, root: "/Users/alex/src/web", host: "mba2", reading: fixture.reading))
        return (log, fixture)
    }

    /// A commit unfolds in one step, with its files: the one open stays until they are read, or for a quarter second.
    func testACommitUnfoldsOnceItsFilesAreRead() async throws {
        let (log, fixture) = sample()
        // Asked before the log is read (a launch's route), by its short hash.
        log.pick("c81a2f4")
        XCTAssertNil(log.picked)
        await log.refresh()
        let first = CommitsFixture.hash("c81a2f4"), second = CommitsFixture.hash("7d04e9b")
        try await TestSupport.eventually { log.picked == first }
        log.listsAll = true
        fixture.hold("commit")
        log.pick(second)
        XCTAssertEqual(log.pending, second)
        XCTAssertEqual(log.picked, first, "the open one stays")
        try await TestSupport.eventually { log.picked == second }
        XCTAssertNil(log.pending)
        XCTAssertFalse(log.listsAll, "another commit lists its first files")
        XCTAssertEqual(log.detail(second), .loading, "its files were slower than the wait")
        fixture.release("commit")
        try await TestSupport.eventually { if case .loaded? = log.detail(second) { true } else { false } }
        // One whose files are known opens at once, and folds.
        log.pick(first)
        XCTAssertEqual(log.picked, first)
        log.pick(nil)
        XCTAssertNil(log.picked)
        log.pickFirst()
        XCTAssertNil(log.picked, "folded, it stays so")
        log.pick(GitHistory.uncommitted)
        XCTAssertEqual(log.picked, GitHistory.uncommitted)
    }

    /// An iPad opens on what is not committed, else on the newest commit.
    func testTheFirstCommitUnfoldsWhereThereIsRoom() async throws {
        let (log, _) = sample()
        log.pickFirst()
        XCTAssertNil(log.picked, "nothing is read yet")
        await log.refresh()
        try await TestSupport.eventually { log.uncommitted }
        log.pickFirst()
        XCTAssertEqual(log.picked, GitHistory.uncommitted)
    }

    /// The rows in sight ask for their sizes together, each once; without an answer nothing is asked until a refresh.
    func testTheRowsInSightReadTheirSizes() async throws {
        let (log, fixture) = sample()
        await log.refresh()
        func asked() -> [[String]] { fixture.calls.compactMap { if case .sizes(let key) = $0 { key.hashes } else { nil } } }
        let shown = log.commits.prefix(3).map(\.hash)
        for hash in shown { log.appeared(hash) }
        try await TestSupport.eventually { shown.allSatisfy { log.size($0) != nil } }
        XCTAssertEqual(asked(), [shown.sorted()], "one read for all of them")
        XCTAssertEqual(log.size(shown[0]), GitCommitSize(files: 4, additions: 61, deletions: 9))
        log.appeared(shown[0])
        fixture.failures["sizes"] = "throw:offline"
        let next = log.commits[3].hash
        log.appeared(next)
        try await TestSupport.eventually { asked().count == 2 }
        try await Task.sleep(for: .milliseconds(200))
        log.appeared(log.commits[4].hash)
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(asked().count, 2, "no answer: nothing more is asked")
        fixture.failures["sizes"] = nil
        await log.refresh()
        try await TestSupport.eventually { log.size(next) != nil }
    }

    /// The marks: a dot widens with its commit's lines, and a small one differs from none.
    func testTheDotsSayTheSizes() {
        func side(_ lines: Int) -> CGFloat { CommitDot.side(GitCommitSize(files: 1, additions: lines, deletions: 0), uncommitted: false) }
        XCTAssertEqual(side(0), CommitDot.side(nil, uncommitted: false), "one not read yet takes the least room")
        XCTAssertLessThan(side(10), side(500))
        XCTAssertLessThan(side(500), side(5_000))
        XCTAssertEqual(side(10_000), CommitDot.widest)
        XCTAssertEqual(side(90_000), CommitDot.widest)
        XCTAssertLessThanOrEqual(CommitDot.widest / 2, CommitsListView.line)
    }

    // MARK: A commit



    /// Copy patch: a merge's against its first parent, as its files; a cut patch and a failure say so.
    func testCopyPatch() async throws {
        let log = try await log("web")
        await log.refresh()
        var copied: [String] = []
        let merge = try find(log, "Merge branch 'router-upgrade'")
        let result = await log.copyPatch(merge) { copied.append($0) }
        XCTAssertEqual(result, .copied)
        XCTAssertTrue(copied.last?.hasPrefix("diff --git a/src/components/NavLink.tsx") == true, "against its first parent: the branch's changes")
        let one = try find(log, "Sidebar theme toggle and unread rows")
        _ = await log.copyPatch(one) { copied.append($0) }
        XCTAssertTrue(copied.last?.hasPrefix("diff --git a/src/components/Sidebar.tsx") == true)
        // A commit the log has not read: nothing is asked.
        let missing = String(repeating: "0", count: 39) + "1"
        let failed = await log.copyPatch(missing) { copied.append($0) }
        XCTAssertEqual(failed, .failed("The commit is not read yet"))
        XCTAssertEqual(copied.count, 2, "nothing copied on a failure")
        XCTAssertEqual(CommitMenuItems.title(.cut(bytes: 8 << 20)), "Patch copied in part")
    }

    /// The tabs' logs are bounded, and one let go while a pushed screen holds it comes back to its tab.
    func testLogsAreBoundedAndAHeldOneComesBack() {
        let commits = MobileCommits(limit: 2)
        let host = UUID()
        let first = TabRef(host: host, key: "a")
        let held = commits.log(first)
        _ = commits.log(TabRef(host: host, key: "b"))
        _ = commits.log(TabRef(host: host, key: "c"))
        XCTAssertTrue(commits.log(first) === held, "the screen still holding it gets the same log")
        var dropped: CommitsLog? = commits.log(TabRef(host: host, key: "d"))
        weak var weakDropped = dropped
        _ = commits.log(TabRef(host: host, key: "e"))
        _ = commits.log(TabRef(host: host, key: "f"))
        dropped = nil
        XCTAssertNil(weakDropped, "nobody holds it: it goes")
    }

    /// A merge's letters come from its first parent, as its counts do; an unsigned commit is not checked.
    func testAMergeIsReadAgainstItsFirstParent() async throws {
        let log = try await log("web")
        await log.refresh()
        let merge = try find(log, "Merge branch 'router-upgrade'"), parent = try find(log, "Release 1.4.0")
        await log.open(merge)
        guard case .loaded(let detail)? = log.detail(merge) else { return XCTFail("no detail") }
        XCTAssertEqual(detail.commit.parents, [parent, try find(log, "Upgrade react-router to v7")])
        XCTAssertEqual(detail.files.map(\.path), ["src/components/NavLink.tsx", "src/router.tsx"],
                       "the branch's two commits, against the first parent")
        XCTAssertEqual(detail.files.map(\.kind), [.modified, .modified])
        XCTAssertNil(log.checks[merge], "an unsigned commit is not checked")
        await log.read(detail.commit, path: "src/router.tsx", oldPath: nil, source: false)
        guard case .diff(let diff)? = log.text(merge, path: "src/router.tsx", source: false) else { return XCTFail("no diff") }
        XCTAssertEqual(diff.path, "src/router.tsx")
        XCTAssertEqual(detail.commit.parents.last, try find(log, "Upgrade react-router to v7"))
    }






























    // MARK: Texts

    func testTexts() throws {
        XCTAssertEqual(CommitsText.age(now.addingTimeInterval(-25 * 60), now: now), "25m")
        XCTAssertEqual(CommitsText.age(now.addingTimeInterval(-30), now: now), "now")
        XCTAssertEqual(CommitsText.age(now.addingTimeInterval(-8 * 86_400), now: now), "1w")
        XCTAssertEqual(CommitsText.age(now.addingTimeInterval(-60 * 86_400), now: now), "2mo")
        XCTAssertEqual(CommitsText.count(shown: 148, exhausted: true, filtered: false), "148 commits")
        XCTAssertEqual(CommitsText.count(shown: 200, exhausted: false, filtered: false), "200+ commits")
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(identifier: "UTC"))
        let today = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 10, day: 23, hour: 9, minute: 30)))
        // Every verdict in the chip's grammar.
        func look(_ verdict: GitSignatureCheck.Verdict, kind: GitSignatureKind = .gpg) -> CommitSignatureText.Look {
            CommitSignatureText.look(kind: kind, check: GitSignatureCheck(verdict: verdict, kind: kind))
        }
        XCTAssertEqual(look(.good(certified: false)).text, "Signed · GPG key, not certified")
        XCTAssertEqual(look(.bad).tone, .bad)
        XCTAssertEqual(look(.unknownKey, kind: .ssh).text, "Unknown key · SSH")
        XCTAssertEqual(look(.expiredKey).tone, .warning)
        XCTAssertEqual(look(.unchecked("gpg: not found")).text, "Unverified · GPG key")
        XCTAssertEqual(CommitSignatureText.look(kind: nil, check: nil).text, "Not signed")
        XCTAssertEqual(CommitSignatureText.look(kind: .ssh, check: nil).tone, .plain, "while it is checked")
        XCTAssertEqual(CommitSignatureText.detail(GitSignatureCheck(verdict: .unknownKey, kind: .ssh, key: "SHA256:abc"), kind: .ssh),
                       "SSH signature from a key not in your allowed signers · SSH key: SHA256:abc")
        var commit = GitCommit(hash: "c81a2f49e0b3d5a7c1f2e4b6d8a0c3e5f7a9b1d2", parents: [], subject: "s", body: "", author: "Alex Rivera",
                               email: "alex@example.com", date: today, refs: [])
        commit.committer = GitPerson(name: "Sam Example", email: "sam@example.com", date: today.addingTimeInterval(3600), zone: "+0000")
        XCTAssertEqual(CommitRow.spoken(commit, now: today.addingTimeInterval(3600)), "s, Alex Rivera, 1 hour ago")
        XCTAssertEqual(CommitRow.spoken(commit, size: GitCommitSize(files: 1, additions: 3, deletions: 0), release: true, now: today.addingTimeInterval(3600)),
                       "Release s, 1 file, 3 added, Alex Rivera, 1 hour ago")
    }

    // MARK: Views

    private func context(push: @escaping (FilesRoute) -> Void = { _ in }) throws -> FilesModeContext {
        let workspace = TabsFixtures.workspace()
        workspace.apply(TabsFixtures.app().topology)
        let tab = try XCTUnwrap(workspace.tab("tmux:app:1"))
        return FilesModeContext(tab: tab, host: workspace.host, mode: .commits, directory: "/Users/alex/src/web",
                                git: SpaceGitFacts.Facts(directory: "/Users/alex/src/web", root: "/Users/alex/src/web", branch: "dark-mode"),
                                availability: .available, push: push)
    }





    private func show(_ view: some View, size: CGSize) throws -> (UIWindow, UIViewController) {
        let scene = try XCTUnwrap(TestSupport.windowScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.isHidden = false
        RunLoop.main.run(until: Date().addingTimeInterval(0.4))
        return (window, host)
    }

    private func accessibilityElements(_ view: UIView) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ element: NSObject) {
            if element.isAccessibilityElement { found.append(element) }
            for child in (element.accessibilityElements as? [NSObject]) ?? [] { walk(child) }
            if let view = element as? UIView { for sub in view.subviews { walk(sub) } }
        }
        walk(view)
        return found
    }

    private func tap(_ label: String, in view: UIView) throws {
        let element = try XCTUnwrap(accessibilityElements(view).first { $0.accessibilityLabel == label }, "no \(label)")
        XCTAssertTrue(element.accessibilityActivate(), "\(label) did not activate")
    }

    func testTheLogDoesNotWaitForTheWorkTree() async throws {
        addTeardownBlock { try await TestSupport.ask("git-gate") }
        try await TestSupport.ask("git-gate", text: "status")
        let log = try await log("web")
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded)
        XCTAssertEqual(log.commits.count, 12)
        XCTAssertFalse(log.uncommitted, "status has not answered")
        XCTAssertNil(log.graph(maxLanes: 4).rows[GitHistory.uncommitted])
        try await TestSupport.ask("git-gate")
        try await TestSupport.eventually { log.uncommitted }
        XCTAssertNotNil(log.graph(maxLanes: 4).rows[GitHistory.uncommitted])
    }

}

extension CommitsTests {
    func testAFileShowsItsDiffAndTheFileAsTheCommitLeftIt() async throws {
        try await TestSupport.ask("git-audit", text: "start")
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("git-audit") } }
        let log = try await log("web")
        await log.refresh()
        let commit = try XCTUnwrap(log.commits.first { $0.subject == "Sidebar theme toggle and unread rows" })
        await log.read(commit, path: "src/components/Sidebar.tsx", oldPath: nil, source: false)
        guard case .diff(let diff)? = log.text(commit.hash, path: "src/components/Sidebar.tsx", source: false) else {
            return XCTFail("no diff")
        }
        let rows = CommitFileRows.diff(diff, path: "src/components/Sidebar.tsx")
        guard case .hunk(let header)? = rows.first else { return XCTFail("starts at its hunk: \(rows.prefix(2))") }
        XCTAssertTrue(header.hasPrefix("@@ -1,20 +1,28 @@"))
        func kinds(_ rows: [CommitFileRows.Row]) -> [DiffLine.Kind] {
            rows.compactMap { if case .line(let kind, _, _) = $0 { kind } else { nil } }
        }
        XCTAssertEqual(kinds(rows).count { $0 == .added }, 14)
        XCTAssertEqual(kinds(rows).count { $0 == .removed }, 6)
        await log.read(commit, path: "src/components/Sidebar.tsx", oldPath: nil, source: true)
        guard case .source(let text)? = log.text(commit.hash, path: "src/components/Sidebar.tsx", source: true) else {
            return XCTFail("no source")
        }
        let calls = try await TestSupport.gitCalls()
        XCTAssertTrue(calls.contains(["show", "--format=", "-U2000000", commit.hash, "--", "src/components/Sidebar.tsx"]))
        XCTAssertEqual(text.split(separator: "\n", omittingEmptySubsequences: false).count - 1, 28, "the new side, whole")
        let source = CommitFileRows.source(text, diff: diff, path: "src/components/Sidebar.tsx")
        XCTAssertEqual(kinds(source).count { $0 == .added }, 14, "the commit's additions marked in the file")
        XCTAssertEqual(kinds(source).count { $0 == .removed }, 6, "its removals where they were")
        XCTAssertEqual(kinds(source).count, 34)
        XCTAssertEqual(CommitFileRows.diff(GitDiff(path: "logo.png", text: "", binary: true, oldSize: 2048, newSize: 4096),
                                           path: "logo.png"), [.note("Binary file · 2.0 KB → 4.1 KB")])
    }
}

extension CommitsTests {
    func testSearchAsksMessagesAndAuthorsAndMergesThem() async throws {
        try await TestSupport.ask("git-audit", text: "start")
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("git-audit") } }
        let log = try await log("web")
        await log.refresh()
        log.apply("router")
        try await TestSupport.eventually { log.search == "router" && log.commits.count == 2 }
        XCTAssertEqual(log.shown.map(\.subject), ["Merge branch 'router-upgrade'", "Upgrade react-router to v7"])
        XCTAssertTrue(log.filtered)
        let calls = try await TestSupport.gitCalls()
        XCTAssertTrue(calls.contains { $0.contains("--grep=router") })
        XCTAssertTrue(calls.contains { $0.contains("--author=router") })
        log.apply("priya")
        try await TestSupport.eventually { log.commits.count == 2 && log.commits.allSatisfy { $0.author == "Priya Example" } }
        XCTAssertEqual(CommitsText.count(shown: log.shown.count, exhausted: log.exhausted, filtered: log.filtered), "2 matching")
        log.endSearch()
        try await TestSupport.eventually { log.commits.count == 12 }
        XCTAssertFalse(log.filtered)
    }
}

extension CommitsTests {
    func testTheFilterMenuNarrowsByScopeAuthorAndSignature() async throws {
        try await TestSupport.ask("git-audit", text: "start")
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("git-audit") } }
        let log = try await log("web")
        await log.refresh()
        XCTAssertEqual(log.authors(), ["Alex Rivera", "Sam Example", "Priya Example"], "most commits first")
        log.author = "Sam Example"
        try await TestSupport.eventually { log.commits.count == 3 && log.commits.allSatisfy { $0.author == "Sam Example" } }
        let calls = try await TestSupport.gitCalls()
        XCTAssertTrue(calls.contains { $0.contains("--author=Sam Example") && !$0.contains { $0.hasPrefix("--grep=") } })
        log.author = nil
        try await TestSupport.eventually { log.commits.count == 12 }
        log.signedOnly = true
        XCTAssertEqual(log.shown.count, 5)
        XCTAssertTrue(log.shown.allSatisfy { $0.signature == .ssh })
        XCTAssertEqual(log.graph(maxLanes: 4), CommitsGraph(), "a filtered log is one line")
        log.signedOnly = false
        log.scope = .all
        try await TestSupport.eventually {
            let calls = try await TestSupport.gitCalls()
            return calls.last { $0.first == "log" && !$0.contains("--pretty=raw") }?.contains("--all") == true && log.phase == .loaded
        }
    }
}

extension CommitsTests {
    func testTheLogArgumentsAreTheMacs() throws {
        XCTAssertThrowsError(try GitQueries.checked("--all"), "only a hash reaches git where a commit is asked")
        XCTAssertThrowsError(try GitQueries.checked("HEAD~1"))
        XCTAssertEqual(try GitQueries.checked("c81a2f4"), "c81a2f4")
    }
}

/// Commit details (C2): Author and Date open popovers with the whole story; the signature is the Author row's badge.
extension CommitsTests {
    func testTheAuthorAndDatePopovers() throws {
        let authored = Date(timeIntervalSince1970: 1_792_363_575)
        var commit = GitCommit(hash: String(("c81a2f4" + "9e0b3d5a7c1f2e4b6d8a0c3e5f7a9b1d2c4e6f8a0b").prefix(40)), parents: [], subject: "s", body: "", author: "Alex Rivera",
                               email: "alex@example.com", date: authored, refs: [], signature: .gpg, zone: "+0200")

        // The author alone: name and email, then the signature (checking, then its verdict and details).
        typealias Fact = CommitFacts.Fact
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: nil),
                       [Fact(title: "Author", text: "Alex Rivera <alex@example.com>"),
                        Fact(title: "Signed · GPG key", text: "Checking the GPG signature…")])
        let good = GitSignatureCheck(verdict: .good(certified: true), kind: .gpg, signer: "Alex Rivera <alex@example.com>", key: "4AEE18F83AFDEB23")
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: good).last,
                       Fact(title: "Signed · GPG key", text: "Alex Rivera <alex@example.com> · GPG key ID: 4AEE18F83AFDEB23"))

        // A signature with a button of its own is not with the author.
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: good, apart: true).map(\.title), ["Author"])
        XCTAssertEqual(CommitFacts.facts(.signature, commit: commit, check: good).map(\.title), ["Signed · GPG key"])

        // Someone else committed it, an hour later: the committer under the author, the commit date under the author's.
        commit.committer = GitPerson(name: "Sam Example", email: "sam@example.com", date: authored.addingTimeInterval(3600), zone: "+0000")
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: good).map(\.title), ["Author", "Committer", "Signed · GPG key"])
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: good)[1].text, "Sam Example <sam@example.com>")
        XCTAssertEqual(GitWhen.events(commit).map(\.title), ["Written", "Committed"])

        // The same person committing later: no Committer line, but both dates; unsigned says so.
        commit.committer = GitPerson(name: "Alex Rivera", email: "alex@example.com", date: authored.addingTimeInterval(60), zone: "+0200")
        commit.signature = nil
        XCTAssertEqual(CommitFacts.facts(.author, commit: commit, check: nil).map(\.title), ["Author", "Not signed"])
        XCTAssertEqual(GitWhen.events(commit).count, 2)
    }
}


extension CommitsTests {
    func testAnEmptyRepositoryHasAnEmptyLog() async throws {
        let log = try await log("empty")
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded)
        XCTAssertTrue(log.commits.isEmpty)
        XCTAssertTrue(log.exhausted)
        try await TestSupport.eventually { log.uncommitted }
        let graph = log.graph(maxLanes: 4)
        XCTAssertNotNil(graph.rows[GitHistory.uncommitted], "the uncommitted changes still show")
        XCTAssertTrue(graph.rows[GitHistory.uncommitted]?.lines.isEmpty == true, "with no line down to a HEAD")
    }

    func testACommitReadsItsFilesRefsAndSignature() async throws {
        try await TestSupport.ask("git-audit", text: "start")
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("git-audit") } }
        let log = try await log("web")
        await log.refresh()
        let hash = try find(log, "Sidebar theme toggle and unread rows")
        await log.open(hash)
        guard case .loaded(let detail)? = log.detail(hash) else { return XCTFail("no detail") }
        let files = detail.files.sorted { $0.path < $1.path }
        XCTAssertEqual(files.map(\.path), ["src/components/Sidebar.tsx", "src/components/ThemeToggle.tsx",
                                           "src/main.tsx", "src/styles/tokens.css"])
        XCTAssertEqual(files.map(\.kind), [.modified, .added, .modified, .modified])
        XCTAssertEqual(files.map(\.additions), [14, 32, 3, 12])
        XCTAssertEqual(files.map(\.deletions), [6, 0, 0, 3])
        XCTAssertEqual(detail.commit.signature, .ssh, "the raw headers read beside the files")
        XCTAssertEqual(detail.commit.body.components(separatedBy: "\n\n").count, 2)
        try await TestSupport.eventually { log.checks[hash] != nil }
        let check = try XCTUnwrap(log.checks[hash])
        XCTAssertEqual(check.verdict, .good(certified: true))
        XCTAssertEqual(CommitSignatureText.look(kind: .ssh, check: check),
                       CommitSignatureText.Look(symbol: "checkmark.seal.fill", text: "Signed · SSH key", tone: .good))
        let calls = try await TestSupport.gitCalls()
        XCTAssertTrue(calls.contains(["verify-commit", "--raw", hash]))
        let commit = try XCTUnwrap(log.commit(hash))
        XCTAssertEqual(commit.refs, [GitRef(name: "dark-mode", kind: .branch, current: true)])
        // The check is started (or not) before `open` returns.
        let unsigned = try find(log, "Docs: deployment notes for the preview environment")
        await log.open(unsigned)
        let after = try await TestSupport.gitCalls()
        XCTAssertFalse(after.contains(["verify-commit", "--raw", unsigned]), "an unsigned commit is not checked")
    }

    /// The list drawn: its rows, its headings, a commit unfolded in place with its message, hash, author, files and
    /// signature, and a file's route.
    func testTheListUnfoldsACommitInPlace() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let queries = try await queries("web")
        let log = CommitsLog()
        var pushed: [FilesRoute] = []
        let context = try context(push: { pushed.append($0) })
        let view = VStack(spacing: 0) {
            CommitsBar(log: log, context: context)
            CommitsListView(log: log, context: context, queries: queries)
        }
        let (window, host) = try show(view, size: CGSize(width: 402, height: 874))
        defer { window.isHidden = true }
        func labels() -> [String] { accessibilityElements(host.view).compactMap(\.accessibilityLabel) }
        try await TestSupport.eventually(diagnostic: "\(labels())") {
            // The uncommitted row comes when `status` answers, after the log, and the sizes with the rows in sight.
            labels().contains { $0.hasPrefix("Sidebar theme toggle and unread rows, 4 files, 61 added, 9 deleted") }
                && labels().contains { $0.hasPrefix("Not committed") }
        }
        XCTAssertNil(log.picked, "a phone opens on the history")
        let merge = try XCTUnwrap(log.commit(try find(log, "Merge branch 'router-upgrade'")))
        XCTAssertTrue(labels().contains(CommitRow.spoken(merge, size: log.size(merge.hash), now: Date())), "\(labels())")
        XCTAssertTrue(labels().contains { $0.hasPrefix("dark-mode") && $0.hasSuffix("12 commits") }, "\(labels())")
        for expected in ["Search commits", "Filter commits", "main"] { XCTAssertTrue(labels().contains(expected), "\(expected) in \(labels())") }
        XCTAssertTrue(labels().contains { $0.hasPrefix("Release Release 1.4.0") }, "its own row is the tag's heading: \(labels())")

        let hash = try find(log, "Sidebar theme toggle and unread rows")
        func row() -> NSObject? { accessibilityElements(host.view).first { $0.accessibilityLabel?.hasPrefix("Sidebar theme toggle") == true } }
        XCTAssertTrue(try XCTUnwrap(row()).accessibilityActivate())
        let short = String(hash.prefix(7))
        try await TestSupport.eventually(diagnostic: "\(labels())") {
            labels().contains("Alex Rivera, Signed · SSH key") && labels().contains("src/components/Sidebar.tsx, Modified, 14 added, 6 deleted")
        }
        XCTAssertEqual(pushed, [], "nothing is pushed")
        for expected in [short, "dark-mode", "4 files, 61 added, 9 deleted", "src/components", "src/components/ThemeToggle.tsx, Added, 32 added"] {
            XCTAssertTrue(labels().contains(expected), "\(expected) in \(labels())")
        }
        XCTAssertTrue(labels().contains { $0.hasPrefix("Theme tokens: dark palette") }, "the history goes on under it")
        try await TestSupport.eventually { log.checks[hash] != nil }
        XCTAssertTrue(CommitFacts.facts(.author, commit: try XCTUnwrap(log.commit(hash)), check: log.checks[hash]).last?.text
            .hasPrefix("alex@example.com · SSH key: SHA256:") == true, "the signature's signer, in the author's popover")
        try tap("src/components/ThemeToggle.tsx, Added, 32 added", in: host.view)
        XCTAssertEqual(pushed, [FilesRoute(mode: .commits, path: "src/components/ThemeToggle.tsx", revision: hash)])
        XCTAssertTrue(try XCTUnwrap(row()).accessibilityActivate())
        try await TestSupport.eventually { log.picked == nil && !labels().contains(short) }
    }
}


extension CommitsTests {
    /// A real pending Git read is cancelled while only its fixture's helper is stopped. No scripted errors.
    func testACancelledReadChangesNothing() async throws {
        let queries = try await queries("web")
        let log = CommitsLog()
        log.attach(queries)
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        func cancelRead() async throws {
            try await TestSupport.ask("fixture-helper", text: "pause")
            let before = AppHelper.asked.withLock { $0.count }
            let reading = Task { await log.refresh() }
            defer { reading.cancel() }
            try await TestSupport.eventually {
                AppHelper.asked.withLock { asks in asks.dropFirst(before).contains {
                    if case .git(.open) = $0.command { return true }; return false
                } }
            }
            reading.cancel()
            try await TestSupport.ask("fixture-helper", text: "resume")
            await reading.value
        }
        try await cancelRead()
        XCTAssertEqual(log.phase, .idle, "not a failure")
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded)
        let rows = log.commits
        try await cancelRead()
        XCTAssertEqual(log.phase, .loaded)
        XCTAssertEqual(log.commits, rows, "Cancelled reads keep what was shown")
        XCTAssertNil(log.stale)
    }
}


extension CommitsTests {
    /// Upstream's denied/disconnected reads come from real grants and an ended real route, not scripted failures.
    func testAFailedReadSaysWhyAndKeepsWhatShows() async throws {
        let log = CommitsLog()
        log.attach(try await queries("web", capabilities: TestSupport.reading.filter { $0 != "git.read" }))
        await log.refresh()
        // Upstream GitQueries itself says "Git metadata"; its scripted test retained the older "Files & git" label.
        XCTAssertEqual(log.phase, .failed("Git isn’t allowed on mba2: turn on Git metadata for this host"))
        let host = try await TestSupport.open()
        let root = try await TestSupport.work() + "/web"
        log.attach(CommitsQueries(source: HelperMobileFilesSource(route: host.route, host: "mba2"), root: root, host: "mba2"))
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded)
        try await TestSupport.close(host)
        await log.refresh()
        XCTAssertEqual(log.phase, .loaded, "the rows stay")
        XCTAssertEqual(log.stale, "mba2 is not connected")
        XCTAssertEqual(log.commits.count, 12)
    }
}


extension CommitsTests {
    /// The real verifier blocks on this fixture's signer FIFO; ending its SSH carrier replaces the scripted loss.
    func testASignatureCheckWithoutAnAnswerCanBeAskedAgain() async throws {
        var record = ResilienceFixture.host("mba2")
        record.udp = false // This check interrupts SSH itself, rather than the default independent UDP carrier.
        let hosts = try await TestSupport.fixtureSessions([record], active: true)
        let host = try XCTUnwrap(hosts.session(record.id))
        try await TestSupport.eventually { host.link == .connected && host.route != nil }
        let root = try await TestSupport.work() + "/web"
        func queries() throws -> CommitsQueries {
            CommitsQueries(source: HelperMobileFilesSource(route: try XCTUnwrap(host.route), host: "mba2"), root: root, host: "mba2")
        }
        let log = CommitsLog()
        log.attach(try queries())
        await log.refresh()
        let hash = try find(log, "Sidebar theme toggle and unread rows")
        addTeardownBlock {
            try await TestSupport.ask("git-signature", text: "restore")
            try await TestSupport.ask("start-sshd")
        }
        try await TestSupport.ask("git-signature", text: "prepare")
        let opening = Task { await log.open(hash) }
        // The acknowledgement comes from the actual ssh-keygen reader opening the FIFO, not a delay.
        try await TestSupport.ask("git-signature", text: "hold")
        await opening.value
        try await TestSupport.ask("stop-sshd")
        try await TestSupport.eventually { log.checks[hash] != nil }
        XCTAssertEqual(log.checks[hash]?.verdict, .unchecked("mba2 did not answer"))
        XCTAssertTrue(log.unanswered.contains(hash))
        XCTAssertEqual(CommitSignatureText.look(kind: .ssh, check: log.checks[hash]).text, "Unverified · SSH key")
        try await TestSupport.ask("git-signature", text: "restore")
        try await TestSupport.ask("start-sshd")
        host.retryNow()
        try await TestSupport.eventually { host.link == .connected && host.route != nil }
        log.attach(try queries())
        log.checkAgain(hash)
        try await TestSupport.eventually { log.checks[hash]?.verdict == .good(certified: true) }
        XCTAssertFalse(log.unanswered.contains(hash))
    }
}
