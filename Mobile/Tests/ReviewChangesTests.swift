import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// Review's changes list (docs/ios.md, Review): the helper reader's git commands (the Mac's `GitQueries`), the status
/// with its counts folded in, untracked diffs and errors; `ReviewChanges`' one read at a time, kept status and cadence;
/// H2's rows, bar and accessory (S4).
@MainActor
final class ReviewChangesTests: RecordedCase {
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

    /// Review's errors in the Mac's words, from real refusals (upstream testErrorsAreWordedAsTheMacs): a folder in no
    /// repository, git's own failure, a grant without git. A git that outlives its deadline is the helper's to run
    /// again (helper/plugins/git `Read::Again`), and a host without git is the git part's (its tests): neither reaches
    /// the app as a failure.
    func testErrorsAreWordedAsTheMacs() async throws {
        let work = try await TestSupport.work()
        func failure(_ folder: String, capabilities: [String] = HelperGrant.capabilities) async throws -> ReviewGitError? {
            let reader = TestSupport.reviewReader(try await TestSupport.open(capabilities: capabilities).route)
            do {
                _ = try await reader.status(work + "/files/" + folder)
                return nil
            } catch {
                return error as? ReviewGitError
            }
        }
        let outside = try await failure("status-outside")
        XCTAssertEqual(outside, .notRepository)
        let broken = try await failure("status-broken")
        XCTAssertEqual(broken, .failed("fatal: bad object HEAD"))
        XCTAssertEqual(broken?.transient, false)
        let denied = try await failure("status", capabilities: HelperGrant.capabilities.filter { $0 != "git.read" })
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
        let reader = TestSupport.reviewReader(route)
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

        // The rows' grammar for a rename and a binary.
        XCTAssertEqual(ReviewChangeRow.lead(renamed), "src/frame.ts → src/")
        XCTAssertEqual(ReviewChangeRow.binary(binary), "binary · 49 KB → 52 KB")
        XCTAssertEqual(ReviewChangeRow.letter(.conflicted), "U")
        XCTAssertEqual(ReviewChangeRow.letter(.untracked), "?")
        XCTAssertEqual(ReviewChangeRow.accessibilityLabel(renamed, comments: 1),
                       "src/layout.ts, Renamed, renamed from src/frame.ts, 2 added, 1 deleted, 1 comment")
    }

    // MARK: ReviewChanges

    private static let place = ReviewPlace(host: UUID(uuidString: "00000000-0000-0000-0000-00000000A001")!, root: root)

    private func status() async throws -> ScriptedStatus {
        let root = try await TestSupport.work() + "/files/review"
        _ = try await AppReplay.call("test.review.files", root) {
            for change in ReviewSample.changes {
                let url = URL(fileURLWithPath: root + "/" + change.path)
                try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try ReviewSample.text(change.path)!.write(to: url, atomically: true, encoding: .utf8)
            }
            return AppReplay.Nothing()
        }
        for name in ["src", "docs", "tests"] { TestSupport.temporary(root + "/" + name) }
        let source = TestSupport.reviewReader(try await TestSupport.open().route)
        return ScriptedStatus(source: source, root: root)
    }

    private func review(_ script: ScriptedStatus?) -> MobileReview {
        let review = MobileReview(repository: ReviewRepository(store: ReviewMemoryStore()), clock: { Date(timeIntervalSince1970: 0) })
        review.reader = { _ in script?.reader }
        return review
    }

    /// One read at a time: refreshes asked during a read make one more read after it; an explicit refresh forgets the
    /// reader's counts first.
    func testOneReadAtATime() async throws {
        let script = try await status()
        // List each of the eight actual files, rather than Git's three untracked directory rows.
        try await TestSupport.ask("review-index", text: "intent")
        addTeardownBlock { try? await TestSupport.ask("review-index", text: "reset") }
        let review = review(script)
        let changes = review.changes(Self.place)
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
        XCTAssertEqual(changes.status?.changes.count, ReviewSample.changes.count)
    }

    /// A failed read keeps the last status and says why; the next answer clears it. Without a reader (offline, no
    /// grant) nothing is read.
    func testAFailedReadKeepsTheLastStatus() async throws {
        let script = try await status()
        let review = review(script)
        let changes = review.changes(Self.place)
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

        let none = self.review(nil)
        let offline = none.changes(Self.place)
        await offline.refresh()
        XCTAssertNil(offline.status)
        XCTAssertFalse(offline.loading)
    }

    /// The watch reads on appear and after every interval; `MobileReview.changed(host:)` refreshes the host's shown
    /// lists (recounting) and no others; an ended watch reads no more.
    func testTheWatchCadence() async throws {
        let script = try await status()
        let review = review(script)
        let changes = review.changes(Self.place)
        let steps = Steps()
        changes.sleep = { _ in await steps.sleep() }
        let other = review.changes(ReviewPlace(host: UUID(), root: Self.root))

        let watch = Task { await changes.watch() }
        try await TestSupport.eventually { script.reads == 1 && steps.pending == 1 }
        XCTAssertEqual(changes.shown, 1)
        steps.step()
        try await TestSupport.eventually { script.reads == 2 && steps.pending == 1 }
        steps.step()
        try await TestSupport.eventually { script.reads == 3 && steps.pending == 1 }

        review.changed(host: Self.place.host)
        try await TestSupport.eventually { script.reads == 4 }
        XCTAssertEqual(script.forgot, 1, "an agent's turn recounts")
        review.changed(host: other.place.host)
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(script.reads, 4, "a list not shown reads when it shows")
        XCTAssertNil(other.status)

        watch.cancel()
        steps.step()
        try await TestSupport.eventually { changes.shown == 0 }
        review.changed(host: Self.place.host)
        for _ in 0..<20 { await Task.yield() }
        XCTAssertEqual(script.reads, 4)
    }

    /// The watch's reads after the first wait for the shared clock's 15 s ticks (`HostTraffic`, with the stats' samples),
    /// every other tick under frugal mode.
    func testTheWatchWaitsForTheSharedClock() async throws {
        let script = ScriptedStatus()
        let review = review(script)
        let changes = review.changes(Self.place)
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

    // MARK: Views

    private func context(_ review: MobileReview, offline: Bool = false, pushed: @escaping (FilesRoute) -> Void = { _ in }) -> ReviewContext {
        ReviewContext(review: review, place: Self.place, tab: TabRef(host: Self.place.host, key: "herdr:app:1"), host: "mba2",
                      branch: "dark-mode", offline: offline, push: pushed)
    }

    private func sampleReview(comments: Bool = true) -> MobileReview {
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let store = ReviewMemoryStore(comments ? [Self.place.scope: Review(comments: ReviewSample.comments(now: now), modified: now)] : [:])
        let review = MobileReview(repository: ReviewRepository(store: store), clock: { now })
        review.reader = { _ in ReviewSample.reader }
        return review
    }

    /// H2: the sample's sections and rows, each row one element with its status, counts and comments in this area; a
    /// tap pushes the change's diff.
    func testTheListShowsTheSectionsRowsAndBadges() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let review = sampleReview()
        var pushed: [FilesRoute] = []
        let (window, host) = try show(ReviewChangesScreen(context: context(review, pushed: { pushed.append($0) })))
        defer { AppReplay.retire { window.isHidden = true } }
        var labels: [String] = []
        try await TestSupport.eventually {
            labels = AccessibilityLabelTests.elements(in: host.view).compactMap(\.accessibilityLabel)
            return labels.contains { $0.hasPrefix("docs/theming.md") }
        }
        for row in ["src/theme.ts, Added, 31 added",
                    "src/components/ThemeToggle.tsx, Added, 48 added, 1 comment",
                    "src/components/Sidebar.tsx, Modified, 14 added, 6 deleted, 2 comments",
                    "src/main.tsx, Modified, 3 added, 1 deleted",
                    "tests/theme.test.ts, Untracked, 27 added",
                    "docs/theming.md, Untracked, 40 added"] {
            XCTAssertTrue(labels.contains(row), "\(row) in \(labels)")
        }
        for header in ["Staged", "Unstaged", "Untracked"] {
            XCTAssertTrue(labels.contains { $0.lowercased().hasPrefix(header.lowercased()) }, "\(header) in \(labels)")
        }
        let sidebar = try XCTUnwrap(AccessibilityLabelTests.elements(in: host.view).first { $0.accessibilityLabel?.hasPrefix("src/components/Sidebar.tsx") == true })
        XCTAssertTrue(sidebar.accessibilityActivate())
        try await TestSupport.eventually { !pushed.isEmpty }
        XCTAssertEqual(pushed.first, .review(GitChange(path: "src/components/Sidebar.tsx", kind: .modified, area: .unstaged)))
    }

    /// The bar: branch, files and counts, and search, which filters the list by path.
    func testTheBarSearchesByPath() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let review = sampleReview()
        let changes = review.changes(Self.place)
        await changes.refresh()
        let (window, host) = try show(ReviewBar(context: context(review)).padding(.horizontal, 16), height: 80)
        defer { AppReplay.retire { window.isHidden = true } }
        var elements: [NSObject] = []
        try await TestSupport.eventually {
            elements = AccessibilityLabelTests.elements(in: host.view)
            return elements.contains { $0.accessibilityLabel == "Search changes" }
        }
        let summary = elements.compactMap(\.accessibilityLabel).first { $0.contains("dark-mode") } ?? ""
        XCTAssertTrue(summary.contains("8 files"), summary)
        XCTAssertTrue(summary.contains("190 added, 18 deleted"), summary)
        XCTAssertTrue(try XCTUnwrap(elements.first { $0.accessibilityLabel == "Search changes" }).accessibilityActivate())
        try await TestSupport.eventually { changes.searching }
        changes.query = "theme"
        let matched = try XCTUnwrap(changes.status).matching(changes.query).changes.map(\.path)
        XCTAssertEqual(matched, ["src/theme.ts", "src/components/ThemeToggle.tsx", "tests/theme.test.ts"])
        try await TestSupport.eventually {
            AccessibilityLabelTests.elements(in: host.view).contains { $0.accessibilityLabel == "Close search" }
        }
    }

    /// The accessory: Create review with the comments and files (opens the sheet for the tab); after Send, "Sent to
    /// claude · 3 comments · Undo" (S4), or "Copied" when the review went to the clipboard.
    func testTheAccessoryCreatesAndShowsTheSentReview() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let review = sampleReview()
        let context = context(review)
        XCTAssertTrue(ReviewAccessory.shows(context))
        XCTAssertFalse(ReviewAccessory.shows(self.context(sampleReview(comments: false))))
        var (window, host) = try show(ReviewAccessory(context: context), height: 60)
        var elements: [NSObject] = []
        try await TestSupport.eventually {
            elements = AccessibilityLabelTests.elements(in: host.view)
            return elements.contains { $0.accessibilityLabel == "Create review" }
        }
        let create = try XCTUnwrap(elements.first { $0.accessibilityLabel == "Create review" })
        XCTAssertEqual(create.accessibilityValue, "3 comments on 2 files")
        XCTAssertTrue(create.accessibilityActivate())
        try await TestSupport.eventually { review.sheet == context.tab }
        window.isHidden = true

        let now = Date(timeIntervalSince1970: 1_800_000_000)
        for agent in ["claude", nil] as [String?] {
            review.sent[Self.place] = ReviewSent(id: UUID(), place: Self.place, agent: agent, comments: 3, files: 2, sent: now,
                                                 until: now.addingTimeInterval(60))
            (window, host) = try show(ReviewAccessory(context: context), height: 60)
            let title = agent.map { "Sent to \($0)" } ?? "Copied"
            try await TestSupport.eventually {
                let labels = AccessibilityLabelTests.elements(in: host.view).compactMap(\.accessibilityLabel)
                return labels.contains(title) && labels.contains("3 comments") && labels.contains("Undo")
            }
            window.isHidden = true
        }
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
    private let source: ReviewGitReader?
    private let root: String
    init(source: ReviewGitReader? = nil, root: String = "") {
        self.source = source
        self.root = root
    }

    private let lock = NSLock()
    private var count = 0
    private var forgets = 0
    private var held = false
    private var failure: ReviewGitError?
    private var waiting: [CheckedContinuation<Void, Never>] = []

    var reads: Int { lock.withLock { count } }
    var forgot: Int { lock.withLock { forgets } }
    var pending: Int { lock.withLock { waiting.count } }
    var hold: Bool {
        get { lock.withLock { held } }
        set { lock.withLock { held = newValue } }
    }
    var fail: ReviewGitError? {
        get { lock.withLock { failure } }
        set { lock.withLock { failure = newValue } }
    }

    var reader: ReviewGitReader {
        ReviewGitReader(status: { _ in try await self.read() }, diff: { _, change in try await self.source?.diff(self.root, change) ?? ReviewSample.diff(change) },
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
        return try await source?.status(root) ?? ReviewSample.status(now: Date(timeIntervalSince1970: 0))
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

extension ReviewChangesTests {
    func testDiffsAndText() async throws {
        let root = try await TestSupport.work() + "/files/reader"
        let route = try await TestSupport.open().route
        let reader = TestSupport.reviewReader(route)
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

extension ReviewChangesTests {
    func testWholeFileFailuresKeepGoneDistinctFromUnknownThroughTheHelper() async throws {
        let root = try await TestSupport.work() + "/review-failures-" + System.uuid().uuidString
        TestSupport.temporary(root)
        _ = try await AppReplay.call("test.review.failure-files", root) {
            try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
            try Data("a file, not a directory".utf8).write(to: URL(fileURLWithPath: root + "/not-directory"))
            try Data("private".utf8).write(to: URL(fileURLWithPath: root + "/denied"))
            try FileManager.default.setAttributes([.posixPermissions: 0], ofItemAtPath: root + "/denied")
            try Data([0xff]).write(to: URL(fileURLWithPath: root + "/binary"))
            return AppReplay.Nothing()
        }
        let route = try await TestSupport.open().route
        let reader = TestSupport.reviewReader(route)
        for (code, path) in [("not_found", "missing/a.swift"), ("not_directory", "not-directory/a.swift"),
                             ("permission_denied", "denied"), ("unsupported", "binary")] {
            let file = await MobileReview.read(path, root: root, reader: reader)
            XCTAssertEqual(file, code == "not_found" || code == "not_directory" ? .gone : .unknown, code)
            if code == "not_found" || code == "not_directory" {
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
                } catch let failure as ReviewGitError {
                    XCTAssertEqual(failure, code == "not_found" ? .notFound(reason) : .notDirectory(reason))
                }
            }
        }
        _ = try await AppHelper.call(Api.Commands.PermissionSet.self,
                                     .init(capabilities: HelperGrant.capabilities(chat: true, files: false)), route: route)
        let unavailable = await MobileReview.read("denied", root: root, reader: reader)
        XCTAssertEqual(unavailable, .unknown, "an unavailable files grant never says the path is gone")
    }
}
