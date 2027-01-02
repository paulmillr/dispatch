import DispatchCore
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The uncommitted changes, Commits' first row unfolded as a commit (docs/ios.md, Files, Commits): the helper reader's git
/// commands (the Mac's `GitQueries`), the status with its counts folded in, untracked diffs and errors;
/// `WorkingTreeChanges`' one read at a time, kept status and cadence; the files listed, a file's diff and Source, and
/// the view.
@MainActor
final class UncommittedChangesTests: RecordedCase {
    nonisolated private static let root = "/Users/alex/src/app"
    nonisolated private static let hash = String(repeating: "a", count: 40)

    /// The status git prints for the fixture: a staged add, an unstaged edit, a staged rename, an unstaged binary, a
    /// conflict, two untracked files (text and binary), an ignored folder.
    nonisolated private static var porcelain: String {
        let h = hash, z = String(repeating: "0", count: 40)
        return [
            "# branch.oid 3f2c1a0e9b8d7c6f5a4b3c2d1e0f9a8b7c6d5e4f",
            "# branch.head dark-mode",
            "# branch.upstream origin/dark-mode",
            "# branch.ab +2 -1",
            "1 A. N... 000000 100644 100644 \(z) \(h) src/theme.ts",
            "1 .M N... 100644 100644 100644 \(h) \(h) src/components/Sidebar.tsx",
            "2 R. N... 100644 100644 100644 \(h) \(h) R100 src/layout.ts",
            "src/frame.ts",
            "1 .M N... 100644 100644 100644 \(h) \(h) assets/logo.png",
            "u UU N... 100644 100644 100644 100644 \(h) \(h) \(h) src/merge.ts",
            "? docs/theming.md",
            "? assets/icon.bin",
            "! node_modules/",
        ].map { $0 + "\0" }.joined()
    }

    // MARK: The helper reader

    /// The reads' errors in the Mac's words, from real refusals (upstream testErrorsAreWordedAsTheMacs): a folder in no
    /// repository, git's own failure, a grant without git. A git that outlives its deadline is the helper's to run
    /// again (helper/plugins/git `Read::Again`), and a host without git is the git part's (its tests): neither reaches
    /// the app as a failure.
    func testErrorsAreWordedAsTheMacs() async throws {
        let work = try await TestSupport.work()
        func failure(_ folder: String, capabilities: [String] = TestSupport.reading) async throws -> WorkingTreeGitError? {
            let reader = TestSupport.workingTreeReader(try await TestSupport.open(capabilities: capabilities).route)
            do {
                _ = try await reader.status(work + "/files/" + folder)
                return nil
            } catch {
                return error as? WorkingTreeGitError
            }
        }
        let outside = try await failure("status-outside")
        XCTAssertEqual(outside, .notRepository)
        let broken = try await failure("status-broken")
        XCTAssertEqual(broken, .failed("fatal: bad object HEAD"))
        XCTAssertEqual(broken?.transient, false)
        let denied = try await failure("status", capabilities: TestSupport.reading.filter { $0 != "git.read" })
        XCTAssertEqual(denied, .unavailable("Git isn’t allowed on this host: turn on Files & git for it"))
        XCTAssertEqual(denied?.transient, false)
    }

    /// The status with the Mac's folds, on upstream's porcelain made by real git (scripts/files_fixture.py
    /// files/status): both sides' counts, the rename, the binary's sizes, the conflict, the untracked files' line counts
    /// and nothing ignored; the counts and sizes are kept until a forget (upstream
    /// testTheHelperReaderFoldsTheMacsStatusCommands; git's own arguments are the helper's git part's now).
    func testTheHelperReaderFoldsTheMacsStatusCommands() async throws {
        let root = try await TestSupport.work() + "/files/status"
        let route = try await TestSupport.open().route
        let reader = TestSupport.workingTreeReader(route)
        func asked(_ match: (Api.Command) -> Bool) -> Int { AppHelper.asked.withLock { $0 }.filter { $0.route == route && match($0.command) }.count }
        let reads = { asked { if case .files(.read) = $0 { true } else { false } } }
        let sizes = { asked { if case .git(.open(let params)) = $0, case .change = params.key.item { true } else { false } } }
        let status = try await reader.status(root)
        XCTAssertEqual(reads(), 2, "the two untracked files, read for their counts")
        XCTAssertEqual(sizes(), 1, "the binary's sizes")

        XCTAssertEqual(status.branch, "dark-mode")
        XCTAssertEqual(status.head?.count, 7)
        XCTAssertEqual(status.ahead, 2)
        XCTAssertEqual(status.behind, 1)
        func change(_ path: String, _ area: GitChangeArea) -> GitChange? { status.changes.first { $0.path == path && $0.area == area } }
        XCTAssertEqual(change("src/theme.ts", .staged)?.additions, 31)
        XCTAssertEqual(change("src/components/Sidebar.tsx", .unstaged)?.deletions, 6)
        let renamed = try XCTUnwrap(change("src/layout.ts", .staged))
        XCTAssertEqual(renamed.kind, .renamed)
        XCTAssertEqual(renamed.oldPath, "src/frame.ts")
        XCTAssertEqual(renamed.additions, 2)
        XCTAssertEqual(renamed.deletions, 1)
        let binary = try XCTUnwrap(change("assets/logo.png", .unstaged))
        XCTAssertTrue(binary.binary)
        XCTAssertEqual(binary.oldSize, 49152)
        XCTAssertEqual(binary.newSize, 52224)
        XCTAssertEqual(change("src/merge.ts", .unstaged)?.kind, .conflicted)
        XCTAssertEqual(change("docs/theming.md", .untracked)?.additions, 4, "the last line has no newline")
        XCTAssertEqual(change("docs/theming.md", .untracked)?.deletions, 0)
        let icon = try XCTUnwrap(change("assets/icon.bin", .untracked))
        XCTAssertTrue(icon.binary)
        XCTAssertNil(icon.additions)
        XCTAssertEqual(icon.newSize, 5)
        XCTAssertFalse(status.changes.contains { $0.path.hasPrefix("node_modules") }, "ignored files are not changes")

        // The next status keeps the counts and sizes; a forget (an explicit refresh) reads them again.
        _ = try await reader.status(root)
        XCTAssertEqual(reads(), 2)
        XCTAssertEqual(sizes(), 1)
        reader.forget(root)
        _ = try await reader.status(root)
        XCTAssertEqual(reads(), 4)
        XCTAssertEqual(sizes(), 2)

        // The rows' grammar for a rename and a conflict, as a commit's rows say them.
        XCTAssertEqual(GitChangesText.path(renamed), "src/frame.ts → src/layout.ts")
        XCTAssertEqual(UncommittedFiles.letter(.conflicted), "U")
        XCTAssertEqual(UncommittedFiles.letter(.untracked), "?")
        XCTAssertEqual(UncommittedFiles.letter(renamed.kind), "R")
    }

    // MARK: WorkingTreeChanges

    private static let place = WorkingTreePlace(host: UUID(uuidString: "00000000-0000-0000-0000-00000000A001")!, root: root)

    private func status() async throws -> ScriptedStatus {
        let root = try await TestSupport.work() + "/files/review"
        _ = try await AppReplay.call("test.working-tree.files", root) {
            for change in WorkingTreeSample.changes {
                let url = URL(fileURLWithPath: root + "/" + change.path)
                try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try WorkingTreeSample.text(change.path)!.write(to: url, atomically: true, encoding: .utf8)
            }
            return AppReplay.Nothing()
        }
        for name in ["src", "docs", "tests"] { TestSupport.temporary(root + "/" + name) }
        let source = TestSupport.workingTreeReader(try await TestSupport.open().route)
        return ScriptedStatus(source: source, root: root)
    }

    private func store(_ script: ScriptedStatus?) -> MobileWorkingTree {
        MobileWorkingTree(reader: { _ in script?.reader })
    }

    /// One read at a time: refreshes asked during a read make one more read after it; an explicit refresh forgets the
    /// reader's counts first.
    func testOneReadAtATime() async throws {
        let script = try await status()
        // List each of the eight actual files, rather than Git's three untracked directory rows.
        try await TestSupport.ask("review-index", text: "intent")
        addTeardownBlock { try? await TestSupport.ask("review-index", text: "reset") }
        let store = store(script)
        let changes = store.changes(Self.place)
        script.hold = true
        let first = Task { await changes.refresh() }
        try await TestSupport.eventually { script.pending == 1 }
        XCTAssertTrue(changes.loading)
        let second = Task { await changes.refresh() }
        let third = Task { await changes.refresh(fresh: true) }
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(script.reads, 1)
        script.release()
        try await TestSupport.eventually { script.pending == 1 }
        XCTAssertEqual(script.reads, 2, "the two asked meanwhile run once, after it")
        XCTAssertEqual(script.forgot, 1)
        script.hold = false
        script.release()
        await first.value
        await second.value
        await third.value
        XCTAssertEqual(script.reads, 2)
        XCTAssertFalse(changes.loading)
        XCTAssertEqual(changes.status?.changes.count, WorkingTreeSample.changes.count)
    }

    /// A failed read keeps the last status and says why; the next answer clears it. Without a reader (offline, no
    /// grant) nothing is read.
    func testAFailedReadKeepsTheLastStatus() async throws {
        let script = try await status()
        let store = store(script)
        let changes = store.changes(Self.place)
        await changes.refresh()
        let shown = try XCTUnwrap(changes.status)
        XCTAssertNil(changes.failure)
        script.fail = .source("The host is offline")
        await changes.refresh()
        XCTAssertEqual(changes.status, shown, "the last list stays")
        XCTAssertEqual(changes.error, "The host is offline")
        script.fail = nil
        await changes.refresh()
        XCTAssertNil(changes.failure)
        XCTAssertEqual(changes.status, shown, "the same status is not written again")

        let none = self.store(nil)
        let offline = none.changes(Self.place)
        await offline.refresh()
        XCTAssertNil(offline.status)
        XCTAssertFalse(offline.loading)
    }

    /// The watch reads on appear and after every interval; `MobileWorkingTree.changed(host:)` refreshes the host's shown
    /// lists (recounting) and no others; an ended watch reads no more.
    func testTheWatchCadence() async throws {
        let script = try await status()
        let store = store(script)
        let changes = store.changes(Self.place)
        let steps = Steps()
        changes.sleep = { _ in await steps.sleep() }
        let other = store.changes(WorkingTreePlace(host: UUID(), root: Self.root))

        let watch = Task { await changes.watch() }
        try await TestSupport.eventually { script.reads == 1 && steps.pending == 1 }
        XCTAssertEqual(changes.shown, 1)
        steps.step()
        try await TestSupport.eventually { script.reads == 2 && steps.pending == 1 }
        steps.step()
        try await TestSupport.eventually { script.reads == 3 && steps.pending == 1 }

        store.changed(host: Self.place.host)
        try await TestSupport.eventually { script.reads == 4 }
        XCTAssertEqual(script.forgot, 1, "an agent's turn recounts")
        store.changed(host: other.place.host)
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(script.reads, 4, "a list not shown reads when it shows")
        XCTAssertNil(other.status)

        watch.cancel()
        steps.step()
        try await TestSupport.eventually { changes.shown == 0 }
        store.changed(host: Self.place.host)
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(script.reads, 4)
    }

    /// The watch's reads after the first wait for the shared clock's 15 s ticks (`HostTraffic`, with the stats' samples),
    /// every other tick under frugal mode.
    func testTheWatchWaitsForTheSharedClock() async throws {
        let script = ScriptedStatus()
        let store = store(script)
        let changes = store.changes(Self.place)
        let sleeper = SteppedSleeper()
        changes.sleep = { try await sleeper.sleep($0) }
        // 5 s past a tick of the shared clock.
        changes.now = { Date(timeIntervalSinceReferenceDate: 800_000_000) }
        changes.frugal = { [unowned self] in self.frugal }
        let watch = Task { await changes.watch() }
        defer { watch.cancel() }
        try await TestSupport.eventually { script.reads == 1 && sleeper.pending == 1 }
        XCTAssertEqual(sleeper.durations, [.seconds(10)], "the next tick at least 7.5 s away")
        frugal = true
        sleeper.step()
        try await TestSupport.eventually { script.reads == 2 && sleeper.pending == 1 }
        XCTAssertEqual(sleeper.durations.last, .seconds(40), "frugal: the next 30 s tick at least 15 s away")
    }

    private var frugal = false

    // MARK: The detail

    private func context(_ store: MobileWorkingTree, offline: Bool = false) -> UncommittedContext {
        UncommittedContext(store: store, place: Self.place, tab: TabRef(host: Self.place.host, key: "tmux:app:1"), host: "mba2",
                           branch: "dark-mode", offline: offline)
    }

    private func sample() -> MobileWorkingTree { MobileWorkingTree(reader: { _ in WorkingTreeSample.reader }) }

    /// The files listed: a path changed in two areas a row in each, ignored files never; a route finds its area's.
    func testTheFilesListedLeaveOutWhatGitIgnores() {
        let both = GitStatus(branch: "main", head: "3f2c1a0", upstream: nil, changes: [
            GitChange(path: "a.ts", kind: .modified, area: .staged, additions: 1, deletions: 0),
            GitChange(path: "a.ts", kind: .modified, area: .unstaged, additions: 3, deletions: 1),
            GitChange(path: "build/", kind: .ignored, area: .untracked)], loadedAt: Date(timeIntervalSince1970: 0))
        XCTAssertEqual(UncommittedFiles.listed(both).map(\.area), [.staged, .unstaged])
        XCTAssertEqual(GitCommitSize(UncommittedFiles.listed(both)), GitCommitSize(files: 1, additions: 4, deletions: 1))
        XCTAssertEqual(UncommittedFiles.change(path: "a.ts", area: .unstaged, in: both)?.additions, 3)
        XCTAssertEqual(UncommittedFiles.change(path: "a.ts", area: nil, in: both)?.area, .staged, "the path's first")
    }

    /// A file's diff, and Source as the working tree has it with the change marked; Source is off where the working
    /// tree does not show the change (a deletion, a staged change changed again, a binary), and then reads no file.
    func testAFileReadsItsDiffAndSourceOnlyWhereTheWorkingTreeShowsIt() async throws {
        final class Reads: @unchecked Sendable { var texts: [String] = [] }
        let reads = Reads()
        let sidebar = "src/components/Sidebar.tsx"
        var changes = WorkingTreeSample.changes
        changes.append(GitChange(path: "src/theme.ts", kind: .modified, area: .unstaged, additions: 2, deletions: 1))
        changes.append(GitChange(path: "src/old.ts", kind: .deleted, area: .unstaged, additions: 0, deletions: 4))
        let status = GitStatus(branch: "dark-mode", head: "3f2c1a0", upstream: nil, changes: changes, loadedAt: Date(timeIntervalSince1970: 0))
        let store = MobileWorkingTree(reader: { _ in
            WorkingTreeReader(status: { _ in status }, diff: { _, change in WorkingTreeSample.diff(change) },
                              text: { path in reads.texts.append(path); return WorkingTreeSample.text(path) })
        })
        let context = context(store)

        let model = UncommittedFileModel(path: sidebar, area: .unstaged)
        await model.reload(context, source: false)
        XCTAssertEqual(model.change.additions, 14, "the change as the status lists it")
        XCTAssertTrue(model.sourceAvailable)
        XCTAssertTrue(reads.texts.isEmpty, "Diff reads no file")
        let diff = try XCTUnwrap(model.rows(source: false))
        XCTAssertTrue(diff.contains { if case .hunk(let text) = $0 { text.contains("+41,17") } else { false } }, "\(diff)")
        XCTAssertNil(model.rows(source: true), "Source not read yet")
        await model.reload(context, source: true)
        XCTAssertEqual(reads.texts, [Self.root + "/" + sidebar])
        let source = try XCTUnwrap(model.rows(source: true))
        XCTAssertGreaterThanOrEqual(source.count, WorkingTreeSample.sidebar.count, "the whole file, the change marked in it")
        XCTAssertTrue(source.contains { if case .line(.added, 3?, _) = $0 { true } else { false } }, "line 3 is added")

        // Staged and changed again: the working tree is not what was staged, so Source is off.
        let staged = UncommittedFileModel(path: "src/theme.ts", area: .staged)
        await staged.reload(context, source: true)
        XCTAssertFalse(staged.sourceAvailable)
        XCTAssertNotNil(staged.rows(source: true), "the diff, not a file")
        let deleted = UncommittedFileModel(path: "src/old.ts", area: .unstaged)
        await deleted.reload(context, source: true)
        XCTAssertFalse(deleted.sourceAvailable)
        XCTAssertEqual(reads.texts.count, 1, "neither read the working tree")

        // No reader (offline, no grant): the screen says so.
        let offline = UncommittedFileModel(path: sidebar, area: .unstaged)
        await offline.reload(self.context(MobileWorkingTree()), source: false)
        XCTAssertEqual(offline.load, .failed("mba2 can’t be read now."))
    }

    /// What "Not committed" unfolds to, drawn: the total over the files, their folders, and a row per change with its
    /// letter, its lines and whether it is staged, each opening its file.
    func testNotCommittedListsItsFilesAsACommitDoes() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let store = sample(), log = CommitsLog()
        var opened: [String] = []
        let view = ScrollView {
            UncommittedUnfolded(context: context(store), log: log, files: CommitFiles.Layout()) { opened.append($0.path) }
        }
        let (window, host) = try show(view)
        defer { AppReplay.retire { window.isHidden = true } }
        var labels: [String] = []
        func read() { labels = AccessibilityLabelTests.elements(in: host.view).compactMap(\.accessibilityLabel) }
        try await TestSupport.eventually {
            read()
            return labels.contains("8 files, 190 added, 18 deleted")
        }
        for row in ["src/theme.ts, Added, 31 added, staged", "src/components", "src/components/Sidebar.tsx, Modified, 14 added, 6 deleted",
                    "docs/theming.md, Untracked, 40 added"] {
            XCTAssertTrue(labels.contains(row), "\(row) in \(labels)")
        }
        let row = try XCTUnwrap(AccessibilityLabelTests.elements(in: host.view).first { $0.accessibilityLabel?.hasPrefix("docs/theming.md") == true })
        XCTAssertTrue(row.accessibilityActivate())
        XCTAssertEqual(opened, ["docs/theming.md"])
    }

    /// A commit of many files lists the ones it changed most until the total is tapped, and the open one.
    func testALargeCommitListsItsLargestFiles() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let log = CommitsLog()
        let files = (1...12).map { GitChange(path: "src/part\($0)/file\($0).ts", kind: .modified, area: .staged, additions: $0 * 10, deletions: 0) }
            + [GitChange(path: "yarn.lock", kind: .modified, area: .staged, additions: 9_000, deletions: 0)]
        let view = ScrollView { CommitFiles(files: files, root: nil, layout: CommitFiles.Layout(), log: log, selected: "src/part6/file6.ts") { _ in } }
        let (window, host) = try show(view)
        defer { AppReplay.retire { window.isHidden = true } }
        func rows() -> [String] { AccessibilityLabelTests.elements(in: host.view).compactMap(\.accessibilityLabel).filter { $0.contains(", Modified") } }
        try await TestSupport.eventually(diagnostic: "\(rows())") { rows().count == 7 }
        XCTAssertEqual(rows().first, "src/part12/file12.ts, Modified, 120 added")
        XCTAssertEqual(rows().last, "src/part6/file6.ts, Modified, 60 added", "past the five, the open one")
        XCTAssertFalse(rows().contains { $0.hasPrefix("yarn.lock") })
        log.listsAll = true
        try await TestSupport.eventually(diagnostic: "\(rows())") { Set(rows()).count == 13 }
    }

    private func show(_ view: some View, height: CGFloat = 900) throws -> (UIWindow, UIViewController) {
        let scene = try XCTUnwrap(TestSupport.windowScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: height)
        let host = UIHostingController(rootView: view.background(Color.canvas))
        window.rootViewController = host
        window.isHidden = false
        return (window, host)
    }
}

/// A status reader whose reads can be held, failed, and counted.
private final class ScriptedStatus: @unchecked Sendable {
    private let source: WorkingTreeReader?
    private let root: String
    init(source: WorkingTreeReader? = nil, root: String = "") {
        self.source = source
        self.root = root
    }

    private let lock = NSLock()
    private var count = 0
    private var forgets = 0
    private var held = false
    private var failure: WorkingTreeGitError?
    private var waiting: [CheckedContinuation<Void, Never>] = []

    var reads: Int { lock.withLock { count } }
    var forgot: Int { lock.withLock { forgets } }
    var pending: Int { lock.withLock { waiting.count } }
    var hold: Bool {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
    var fail: WorkingTreeGitError? {
        get { lock.withLock { failure } }
        set { lock.withLock { failure = newValue } }
    }

    var reader: WorkingTreeReader {
        WorkingTreeReader(status: { _ in try await self.read() }, diff: { _, change in try await self.source?.diff(self.root, change) ?? WorkingTreeSample.diff(change) },
                        text: { try await self.source?.text($0) }, forget: { _ in
                            self.lock.withLock { self.forgets += 1 }
                            self.source?.forget(self.root)
                        })
    }

    func release() {
        let resumed = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            defer { waiting = [] }
            return waiting
        }
        for continuation in resumed { continuation.resume() }
    }

    private func read() async throws -> GitStatus {
        let hold = lock.withLock { count += 1; return held }
        if hold { await withCheckedContinuation { continuation in lock.withLock { waiting.append(continuation) } } }
        if let failure = fail { throw failure }
        return try await source?.status(root) ?? WorkingTreeSample.status(now: Date(timeIntervalSince1970: 0))
    }
}

/// A sleep that ends when the test steps it.
private final class Steps: @unchecked Sendable {
    private let lock = NSLock()
    private var waiting: [CheckedContinuation<Void, Never>] = []

    var pending: Int { lock.withLock { waiting.count } }

    func sleep() async {
        await withCheckedContinuation { continuation in lock.withLock { waiting.append(continuation) } }
    }

    func step() {
        let resumed = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            defer { waiting = [] }
            return waiting
        }
        for continuation in resumed { continuation.resume() }
    }
}

import DispatchWire

extension UncommittedChangesTests {
    func testDiffsAndText() async throws {
        let root = try await TestSupport.work() + "/files/reader"
        let route = try await TestSupport.open().route
        let reader = TestSupport.workingTreeReader(route)
        let start = AppHelper.asked.withLock { $0.count }
        func git() -> [Api.GitOpenParams] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
                if $0.route == route, case .git(.open(let params)) = $0.command { return params }
                return nil
            }
        }
        func reads() -> [Api.FilesReadParams] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
                if $0.route == route, case .files(.read(let params)) = $0.command { return params }
                return nil
            }
        }
        let sidebar = try await reader.diff(root, GitChange(path: "src/components/Sidebar.tsx", kind: .modified, area: .unstaged))
        XCTAssertTrue(sidebar.text.contains("+new"))
        _ = try await reader.diff(root, GitChange(path: "src/layout.ts", oldPath: "src/frame.ts", kind: .renamed, area: .staged))
        XCTAssertEqual(git().last?.key.item, .change(.init(cached: true, paths: .init(path: "src/layout.ts", old: "src/frame.ts"))))
        _ = try await reader.diff(root, GitChange(path: "src/[id].ts", kind: .modified, area: .unstaged))
        XCTAssertEqual(git().last?.key.item, .change(.init(cached: false, paths: .init(path: "src/[id].ts", old: nil))))

        let notes = try await reader.diff(root, GitChange(path: "docs/theming.md", kind: .untracked, area: .untracked))
        XCTAssertEqual(notes.text, """
            diff --git a/docs/theming.md b/docs/theming.md
            new file mode 100644
            --- /dev/null
            +++ b/docs/theming.md
            @@ -0,0 +1,4 @@
            +# Theming
            +
            +Tokens.
            +Last line
            \\ No newline at end of file

            """)
        XCTAssertEqual(reads().last?.length, 2 << 20)
        let icon = try await reader.diff(root, GitChange(path: "assets/icon.bin", kind: .untracked, area: .untracked))
        XCTAssertTrue(icon.binary)
        XCTAssertEqual(icon.newSize, 5)
        let text = try await reader.text(root + "/src/theme.ts")
        XCTAssertEqual(text, "one\ntwo\n")
        XCTAssertEqual(reads().last?.path, Array((root + "/src/theme.ts").utf8))
        let refused = try await reader.text(root + "/assets/icon.bin")
        XCTAssertNil(refused, "binary or too large: nothing to show")
    }
}

extension UncommittedChangesTests {
    func testWholeFileFailuresKeepGoneDistinctFromUnreadableThroughTheHelper() async throws {
        let root = try await TestSupport.work() + "/working-tree-failures-" + System.uuid().uuidString
        TestSupport.temporary(root)
        _ = try await AppReplay.call("test.working-tree.failure-files", root) {
            try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
            try Data("a file, not a directory".utf8).write(to: URL(fileURLWithPath: root + "/not-directory"))
            try Data("private".utf8).write(to: URL(fileURLWithPath: root + "/denied"))
            try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: root + "/denied")
            try Data([0xff]).write(to: URL(fileURLWithPath: root + "/binary"))
            return AppReplay.Nothing()
        }
        let route = try await TestSupport.open().route
        let reader = TestSupport.workingTreeReader(route)
        for (code, path) in [("not_found", "missing/a.swift"), ("not_directory", "not-directory/a.swift")] {
            var message: String?
            do {
                _ = try await MobileParts.text(root + "/" + path, route: route)
                XCTFail("a missing file answered")
            } catch let failure as HelperFailure {
                XCTAssertEqual(failure.code, code)
                message = failure.message
            }
            let reason = try XCTUnwrap(message)
            do {
                _ = try await reader.text(root + "/" + path)
                XCTFail("a missing file answered")
            } catch let failure as WorkingTreeGitError {
                XCTAssertEqual(failure, code == "not_found" ? .notFound(reason) : .notDirectory(reason))
                XCTAssertFalse(failure.transient)
            }
        }
        let binary = try await reader.text(root + "/binary")
        XCTAssertNil(binary, "binary: nothing to show")
        do {
            _ = try await reader.text(root + "/denied")
            XCTFail("an unreadable file answered")
        } catch let failure as WorkingTreeGitError {
            XCTAssertTrue(failure.transient, "unreadable, not gone")
        }
    }
}
