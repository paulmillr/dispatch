import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// The Commits tab as it draws, hosted in `FilesView`
/// with the log, status, sizes and details the git data layer would leave in the session: captured, read by accessibility
/// and OCR, clicked and keyed. Desktop cases: they open windows.
@MainActor
final class GitCommitsPresentationTests: RecordedCase {
    private lazy var now = System.date()

    private func hash(_ short: String) -> String { short + String(repeating: "0", count: 40 - short.count) }

    private func commit(_ short: String, _ subject: String, _ parent: String?, hours: Double, body: String = "", refs: [GitRef] = []) -> GitCommit {
        GitCommit(hash: hash(short), parents: parent.map { [hash($0)] } ?? [], subject: subject, body: body, author: "Sam Example",
                  email: "sam@example.com", date: now.addingTimeInterval(-hours * 3_600), refs: refs)
    }

    private func change(_ path: String, _ added: Int, _ removed: Int, _ kind: GitChangeKind = .modified, area: GitChangeArea = .staged) -> GitChange {
        GitChange(path: path, kind: kind, area: area, additions: added, deletions: removed)
    }

    private lazy var files = [
        change("src/routes/billing.ts", 80, 42), change("src/routes/webhooks.ts", 31, 4), change("src/lib/db.ts", 3, 0),
        change("src/lib/retry/queue.ts", 120, 0, .added), change("tests/routes/billing.test.ts", 64, 12),
        change("tests/routes/webhooks.test.ts", 22, 0, .added), change("tests/fixtures.ts", 9, 1), change("CHANGELOG.md", 4, 0),
        change("README.md", 1, 1),
    ]

    private func session(_ session: FilesSession = FilesSession(id: System.uuid())) -> FilesSession {
        let source = FakeFilesSource.mockupAPI()
        session.home = source.home
        session.availability = .available(source)
        session.git = .repository(GitRepository(root: "/Users/ivan/src/api"))
        session.tab = .commits
        let commits = [
            commit("c28855c", "Make webhook retries idempotent, whatever attempt they come in with", "b17e2a4", hours: 0.6, body: """
                Stripe retries the same event with a new attempt counter, so a guard
                that counts attempts processes it twice. Key on the event's id instead
                and remember it for a day, which is as long as Stripe goes on trying.

                - The queue keeps its ids in the database, not in memory
                - A retry answers 200 with "duplicate", so Stripe stops
                - Events older than a day are dropped on the next write
                - Tests cover two workers taking the same event at once, which
                  is how the double charge came about in the first place
                - The metrics count duplicates apart from what was handled

                Older events are not replayed: their ids were never kept.
                """, refs: [GitRef(name: "feature/retries", kind: .branch, current: true)]),
            commit("b17e2a4", "Keep the retry queue bounded", "a93f0d1", hours: 3),
            commit("a93f0d1", "Show plan limits on the usage card", "9d0c3b2", hours: 26, refs: [GitRef(name: "origin/main", kind: .remote, current: false)]),
            commit("9d0c3b2", "Bump stripe to 14.2", "5f4c2d8", hours: 50),
            commit("5f4c2d8", "Reorganize routes by domain", "4a3b1c7", hours: 99, refs: [GitRef(name: "v2.4.0", kind: .tag, current: false)]),
            commit("4a3b1c7", "2.3.1", "3c2d9e6", hours: 120, refs: [GitRef(name: "v2.3.1", kind: .tag, current: false)]),
            commit("3c2d9e6", "Use pnpm 9 in CI", nil, hours: 130),
        ]
        session.gitRefs = [GitRefRecord(refname: "refs/heads/feature/retries", hash: hash("c28855c"), head: true),
                           GitRefRecord(refname: "refs/remotes/origin/main", hash: hash("a93f0d1"), head: false)]
        session.log = GitLog(commits: commits, exhausted: true, scope: .branch, filter: "", loadedAt: now)
        session.status = GitStatus(branch: "feature/retries", head: "c28855c", upstream: "origin/feature/retries", ahead: 2, changes: [
            change("src/routes/billing.ts", 8, 5, area: .unstaged), change("src/lib/db.ts", 1, 0, area: .staged),
            change("tests/idempotency.test.ts", 14, 0, .untracked, area: .untracked),
        ], loadedAt: now)
        for (short, added, removed) in [("c28855c", 334, 60), ("b17e2a4", 41, 3), ("a93f0d1", 905, 310), ("9d0c3b2", 12, 12), ("5f4c2d8", 2_400, 9_000)] {
            session.commitSizes[hash(short)] = GitCommitSize(files: 3, additions: added, deletions: removed)
        }
        pick("c28855c", session)
        return session
    }

    /// The commit picked, its detail loaded, as the loader leaves them.
    private func pick(_ short: String, _ session: FilesSession) {
        session.selectedCommit = hash(short)
        guard let commit = session.log?.commits.first(where: { $0.hash == hash(short) }) else { return }
        session.commitDetail = GitCommitDetail(commit: commit, files: files)
    }

    /// The opened file's diff, as the loader answers it.
    private func answer(_ session: FilesSession) {
        guard let commit = session.selectedCommit, let path = session.commitFile else { return }
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: commit, path: path),
                                          diff: GitDiff(path: path, text: GitUncommittedPresentationTests.billingDiff))
    }

    private func window(_ session: FilesSession, width: CGFloat = 700, height: CGFloat = 820) throws -> NSWindow {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: height), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: FilesView(session: session).environment(\.appTypography, AppTypography())
            .preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        addTeardownBlock { @MainActor in try await AppReplay.retire {
            window.orderOut(nil)
            window.contentView = nil
        } }
        return window
    }

    /// In the window, and in the one a file's code is in over the whole of it (`GitCodeWindow`).
    private func frames(_ identifier: String, _ window: NSWindow) -> [NSRect] { places(identifier, window).map(\.frame) }
    private func places(_ identifier: String, _ window: NSWindow) -> [(window: NSWindow, frame: NSRect)] {
        ([window] + (window.childWindows ?? []).filter { $0 is GitCodePanel }).flatMap { window in
            PresentationTestSupport.accessibilityFrames(identifier, in: window).map { (window, $0) }
        }
    }

    private func appears(_ identifiers: String..., in window: NSWindow, file: StaticString = #filePath, line: UInt = #line) async throws {
        for identifier in identifiers {
            try await TestSupport.eventually(file: file, line: line, diagnostic: "No element \(identifier) among \(Set(PresentationTestSupport.accessibilityIdentifiers(in: window)).sorted())") {
                !frames(identifier, window).isEmpty
            }
        }
    }

    private func click(_ identifier: String, in window: NSWindow, file: StaticString = #filePath, line: UInt = #line,
                       until done: @escaping @MainActor () -> Bool) async throws {
        try await appears(identifier, in: window, file: file, line: line)
        let (target, frame) = try XCTUnwrap(places(identifier, window).first, file: file, line: line)
        try await PresentationTestSupport.hoverAndClick(target, at: NSPoint(x: frame.midX, y: frame.midY))
        try await TestSupport.eventually(file: file, line: line, diagnostic: "Clicking \(identifier) at \(frame) did nothing") { done() }
    }

    /// Clicks a word as it is drawn: one inside a text has no element of its own.
    private func click(text: String, in window: NSWindow) async throws {
        try await Task.sleep(for: .milliseconds(300))
        let root = try XCTUnwrap(window.contentView), snapshot = try await PresentationTestSupport.capture(window)
        let boxes = try snapshot.recognizedText().compactMap { $0.topCandidates(1).first }.compactMap { line -> CGRect? in
            guard let range = line.string.range(of: text, options: .backwards) else { return nil }
            return try line.boundingBox(for: range)?.boundingBox
        }
        let box = try XCTUnwrap(boxes.first, "\(text) was not read")
        try await PresentationTestSupport.hoverAndClick(window, at: root.convert(NSPoint(x: box.midX * root.bounds.width,
            y: (root.isFlipped ? 1 - box.midY : box.midY) * root.bounds.height), to: nil))
    }

    private func key(_ characters: String, _ code: UInt16, in window: NSWindow) throws {
        window.sendEvent(try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                                        windowNumber: window.windowNumber, context: nil, characters: characters,
                                                        charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code)))
    }

    private func capture(_ window: NSWindow, _ name: String) async throws {
        // The layout settles (a scroll, a measured message) before the picture.
        try await Task.sleep(for: .milliseconds(350))
        _ = try await PresentationTestSupport.capture(window, named: "git-overview-" + name, in: "files-audit")
    }

    func testScrollUnfoldsACommitAndItsFilesInPlace() async throws {
        let session = session(), window = try window(session)
        try await appears("git-overview-header", "git-commit-c28855c", "git-commit-body",
                          "git-overview-file-src/routes/billing.ts", "git-overview-more-files", "git-history-origin/main", "git-history-v2.4.0", in: window)
        XCTAssertTrue(frames("files-header", window).isEmpty, "Commits heads itself")
        // Who and when stand at the row's end alone, a button there.
        XCTAssertEqual(frames("git-commit-date-info", window).count, 1)
        XCTAssertTrue(frames("git-commit-author", window).isEmpty)
        XCTAssertTrue(frames("git-commit-date", window).isEmpty)
        // More goes on after the message's last words, in the text itself; Less ends the whole of it.
        let body = { PresentationTestSupport.accessibilityLabels("git-commit-body", in: window).first ?? "" }
        try await TestSupport.eventually(diagnostic: body()) { body().hasSuffix("… More") }
        let short = try XCTUnwrap(frames("git-commit-body", window).first).height
        try await click(text: "More", in: window)
        try await TestSupport.eventually(diagnostic: body()) { body().hasSuffix("never kept. Less") }
        XCTAssertGreaterThan(try XCTUnwrap(frames("git-commit-body", window).first).height, short)
        try await capture(window, "scroll-message")
        try await click(text: "Less", in: window)
        try await TestSupport.eventually(diagnostic: body()) { body().hasSuffix("… More") }
        XCTAssertTrue(frames("git-overview-file-README.md", window).isEmpty, "the largest files only")
        XCTAssertTrue(frames("git-diff-hunk-0", window).isEmpty, "no code until a file is chosen")
        // The commit's size stands over the list, in place of anything beside the title; a click lists the rest.
        let end = { PresentationTestSupport.accessibilityLabels("git-overview-more-files", in: window) }
        XCTAssertEqual(end().first, "Show all 9 files, 334 added, 60 removed")
        try await capture(window, "scroll")

        // A file's code opens in a panel over the history, which stays where it was; its bar goes on to the next file.
        let row = try XCTUnwrap(frames("git-overview-file-src/routes/billing.ts", window).first)
        try await click("git-overview-file-src/routes/billing.ts", in: window) { session.openedFile != nil }
        answer(session)
        try await appears("git-overview-code", "git-diff-hunk-0", in: window)
        XCTAssertEqual(try XCTUnwrap(frames("git-overview-file-src/routes/billing.ts", window).first).minY, row.minY, accuracy: 1)
        let panel = try XCTUnwrap(frames("git-overview-code", window).first)
        XCTAssertGreaterThan(panel.width, 640, "almost as wide as the pane")
        XCTAssertGreaterThanOrEqual(panel.minY, 10, "inside it")
        XCTAssertEqual(PresentationTestSupport.accessibilityLabels("git-overview-code-place", in: try XCTUnwrap(window.childWindows?.first)).first, "1 of 9")
        XCTAssertEqual(window.childWindows?.first?.frame, window.convertToScreen(try XCTUnwrap(window.contentView).frame), "over the pane")
        try await capture(try XCTUnwrap(window.childWindows?.first), "scroll-file")
        try await click("git-overview-code-next", in: window) { session.commitFile == "src/lib/retry/queue.ts" }
        answer(session)
        try key("\u{F701}", 125, in: window)
        try await TestSupport.eventually { session.commitFile == "tests/routes/billing.test.ts" }
        try key("\u{1B}", 53, in: window)
        try await TestSupport.eventually { session.openedFile == nil && self.frames("git-overview-code", window).isEmpty }
        // Its bar and a click beside it, once the pointer has rested: they went to the row under the panel then.
        try await click("git-overview-file-src/routes/billing.ts", in: window) { session.openedFile != nil }
        answer(session)
        try await TestSupport.pause(for: .milliseconds(1_500))
        try await click("git-diff-mode-source", in: window) { session.diffMode == .source }
        session.diffMode = .diff
        try await click("git-overview-code-close", in: window) { session.openedFile == nil }
        XCTAssertEqual(session.selectedCommit, hash("c28855c"))
        try await click("git-overview-file-src/routes/billing.ts", in: window) { session.openedFile != nil }
        try await appears("git-overview-code", in: window)
        try await TestSupport.pause(for: .milliseconds(1_500))
        try await PresentationTestSupport.hoverAndClick(try XCTUnwrap(window.childWindows?.first), at: NSPoint(x: 8, y: panel.midY))
        try await TestSupport.eventually { session.openedFile == nil }
        XCTAssertEqual(session.selectedCommit, hash("c28855c"))

        // Another commit opens where it stands, in sight; its own title folds it.
        try await click("git-commit-b17e2a4", in: window) { session.selectedCommit == self.hash("b17e2a4") }
        pick("b17e2a4", session)
        try await TestSupport.eventually { frames("git-overview-file-src/routes/billing.ts", window).count == 1 }
        let title = try XCTUnwrap(frames("git-commit-b17e2a4", window).first)
        XCTAssertLessThan(title.maxY, 820)
        XCTAssertGreaterThan(title.minY, 0)
        try await capture(window, "scroll-older")
        try await click("git-overview-more-files", in: window) { !self.frames("git-overview-file-README.md", window).isEmpty }
        XCTAssertEqual(PresentationTestSupport.accessibilityLabels("git-overview-totals", in: window).first, "9 files, 334 added, 60 removed")
        try await capture(window, "scroll-all-files")
        try await click("git-commit-b17e2a4", in: window) { session.selectedCommit == nil }
        // A release's own commit is its heading; a tag on a commit that says something else stands over it.
        XCTAssertTrue(frames("git-history-v2.3.1", window).isEmpty)
        XCTAssertEqual(PresentationTestSupport.accessibilityLabels("git-commit-4a3b1c7", in: window).first?.hasPrefix("Release 2.3.1"), true)
        try await capture(window, "scroll-folded")

        // The keyboard: ↓ opens the next commit, → its files, ⏎ one of them; esc backs out a step at a time.
        try key("\u{F701}", 125, in: window)
        try await TestSupport.eventually { session.selectedCommit == FilesSession.uncommitted }
        try key("\u{F701}", 125, in: window)
        try await TestSupport.eventually { session.selectedCommit == self.hash("c28855c") }
        pick("c28855c", session)
        try key("\u{F703}", 124, in: window)
        try key("\u{F701}", 125, in: window)
        try key("\r", 36, in: window)
        try await TestSupport.eventually { session.openedFile == "staged:src/lib/retry/queue.ts" }
        try key("\u{1B}", 53, in: window)
        try await TestSupport.eventually { session.openedFile == nil }
        try key("\u{F702}", 123, in: window)
        try key("\u{F701}", 125, in: window)
        try await TestSupport.eventually { session.selectedCommit == self.hash("b17e2a4") }
    }

    /// A commit of many files lists the ones it changed most, the folder after the name; the total lists them all by folder. One
    /// the keyboard goes to past them gets its row, and a commit of a few files has no preview.
    func testALargeCommitListsItsLargestFiles() async throws {
        let session = session(), window = try window(session)
        func listed() -> [String] {
            self.files.map(\.path).compactMap { path in frames("git-overview-file-" + path, window).first.map { (path, $0.maxY) } }.sorted { $0.1 > $1.1 }.map(\.0)
        }
        let largest = ["src/routes/billing.ts", "src/lib/retry/queue.ts", "tests/routes/billing.test.ts", "src/routes/webhooks.ts", "tests/routes/webhooks.test.ts"]
        try await TestSupport.eventually(diagnostic: "\(listed())") { listed() == largest }
        func folders() -> Int { PresentationTestSupport.accessibilityFrames(matching: { $0.hasPrefix("git-overview-folder-") }, in: window).count }
        XCTAssertEqual(folders(), 0)
        session.fileCursor = "staged:tests/fixtures.ts"
        try await TestSupport.eventually(diagnostic: "\(listed())") { listed() == largest + ["tests/fixtures.ts"] }
        session.fileCursor = nil
        try await click("git-overview-more-files", in: window) { session.listsAllFiles }
        try await TestSupport.eventually(diagnostic: "\(listed())") { listed().count == 9 && folders() > 0 }
        session.selectedCommit = nil
        pick("c28855c", session)
        XCTAssertFalse(session.listsAllFiles, "another commit starts with its largest")
        session.commitDetail?.files = Array(files.prefix(8))
        try await appears("git-overview-totals", "git-overview-folder-src/routes", in: window)
        XCTAssertEqual(listed().count, 8, "a few files are all there")
        try await capture(window, "scroll-few")
    }

    /// From `GitCommitsView.wide` on, the files fill columns until one is chosen; its code shows beside them, and they stay in sight.
    func testAWidePaneShowsCodeBesideTheFiles() async throws {
        let session = session(), window = try window(session, width: 1300, height: 800)
        let billing = "git-overview-file-src/routes/billing.ts"
        try await appears(billing, "git-overview-file-CHANGELOG.md", "git-commit-body", "git-overview-more-files", in: window)
        XCTAssertEqual(PresentationTestSupport.accessibilityLabels("git-commit-b17e2a4", in: window).first?.contains("Sam Example"), true)
        XCTAssertEqual(frames("git-commit-author-info", window).count, 1)
        XCTAssertLessThan(try XCTUnwrap(frames("git-commit-hash", window).first).maxX, try XCTUnwrap(frames("git-commit-author-info", window).first).minX)
        let body = try XCTUnwrap(frames("git-commit-body", window).first), row = try XCTUnwrap(frames(billing, window).first)
        XCTAssertGreaterThan(body.minY, row.maxY, "the message stands over the files")
        let title = try XCTUnwrap(frames("git-commit-c28855c", window).first), other = try XCTUnwrap(frames("git-commit-b17e2a4", window).first)
        XCTAssertEqual(title.minX, other.minX, accuracy: 0.5, "an open commit stands where the others do")
        XCTAssertEqual(title.width, other.width, accuracy: 0.5)
        XCTAssertGreaterThan(try XCTUnwrap(frames("git-overview-file-CHANGELOG.md", window).first).minX, row.maxX, "the files fill columns")
        XCTAssertTrue(frames("git-overview-code", window).isEmpty, "no code until a file is chosen")
        try await capture(window, "scroll-wide")

        // Code longer than the window.
        let long = "@@ -1,2 +1,160 @@\n import { db } from '../lib/db'\n" + (1...158).map { "+const step\($0) = \($0)\n" }.joined() + " export default db\n"
        try await click(billing, in: window) { session.openedFile != nil }
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: hash("c28855c"), path: files[0].path), diff: GitDiff(path: files[0].path, text: long))
        try await appears("git-overview-code", "git-diff-hunk-0", "git-commit-body", in: window)
        let open = try XCTUnwrap(frames(billing, window).first)
        XCTAssertEqual(open.minX, row.minX, accuracy: 1, "the first column stays where it is")
        XCTAssertEqual(open.minY, row.minY, accuracy: 1)
        XCTAssertEqual(try XCTUnwrap(frames("git-overview-file-CHANGELOG.md", window).first).minX, row.minX, accuracy: 1, "the others fold into it")
        let code = try XCTUnwrap(frames("git-overview-code", window).first)
        XCTAssertGreaterThan(code.minX, open.maxX)
        XCTAssertLessThan(code.maxY, try XCTUnwrap(frames("git-commit-body", window).first).minY + 1, "under the message")
        try await capture(window, "scroll-wide-code")

        // The code scrolls by; the files stay in sight, and can be clicked where they stand.
        func scrolls(_ view: NSView) -> [NSScrollView] { (view as? NSScrollView).map { [$0] } ?? [] + view.subviews.flatMap(scrolls) }
        let scroll = try XCTUnwrap(window.contentView.map(scrolls)?.max { ($0.documentView?.frame.height ?? 0) < ($1.documentView?.frame.height ?? 0) })
        scroll.contentView.scroll(to: NSPoint(x: 0, y: 1_200))
        scroll.reflectScrolledClipView(scroll.contentView)
        try await TestSupport.eventually(diagnostic: "\(frames(billing, window))") {
            frames(billing, window).first.map { $0.minY > 600 && $0.maxY < 800 } ?? false
        }
        try await capture(window, "scroll-wide-scrolled")
        try await click("git-overview-file-src/routes/webhooks.ts", in: window) { session.commitFile == "src/routes/webhooks.ts" }
        answer(session)
        // Another file's code starts in sight.
        try await TestSupport.eventually(diagnostic: "\(frames("git-overview-code", window))") {
            frames("git-overview-code", window).first.map { $0.maxY > 200 && $0.maxY <= 801 } ?? false
        }
        try await capture(window, "scroll-wide-next")

        // ↓ goes on to the next file's code, as the list has the keyboard; its ✕ closes it.
        try key("\u{F701}", 125, in: window)
        try await TestSupport.eventually { session.commitFile == "tests/routes/webhooks.test.ts" }
        try await click("git-overview-code-close", in: window) { session.openedFile == nil }
    }

    /// It in a narrow pane, a wide window, a short one and the light theme.
    func testItFitsItsPane() async throws {
        let theme = SidebarThemeStore.shared.current, scheme = ChatThemeStore.shared.current
        addTeardownBlock { @MainActor in SidebarThemeStore.shared.current = theme; ChatThemeStore.shared.current = scheme }
        let light = ChatTheme(config: SwiftEngine.parse(SidebarTheme.light.defaultColorSchemeOverrides, dark: false), preferences: Preferences())
        let session = session(), window = try window(session, width: 420, height: 600)
        try await appears("git-overview-file-src/routes/billing.ts", in: window)
        try await capture(window, "scroll-narrow")
        window.setContentSize(NSSize(width: 1300, height: 800))
        try await appears("git-overview-file-src/routes/billing.ts", in: window)
        try await capture(window, "scroll-wide")
        window.setContentSize(NSSize(width: 700, height: 360))
        session.openFile(files[0])
        answer(session)
        try await appears("git-diff-hunk-0", in: window)
        try await capture(window, "scroll-short")
        session.closeFile()
        SidebarThemeStore.shared.current = .light
        ChatThemeStore.shared.current = light
        window.appearance = NSAppearance(named: .aqua)
        window.setContentSize(NSSize(width: 700, height: 820))
        try await capture(window, "scroll-light")
        SidebarThemeStore.shared.current = theme
        ChatThemeStore.shared.current = scheme
        window.orderOut(nil)
    }

    /// A chosen scheme's own colours, in the light app.
    func testItTakesAChosenSchemesColors() async throws {
        let theme = SidebarThemeStore.shared.current, scheme = ChatThemeStore.shared.current
        addTeardownBlock { @MainActor in SidebarThemeStore.shared.current = theme; ChatThemeStore.shared.current = scheme }
        let session = session(), window = try window(session)
        try await appears("git-commit-c28855c", in: window)
        SidebarThemeStore.shared.current = .light
        window.appearance = NSAppearance(named: .aqua)
        for name in ["Root Access", "Red Alert", "Bluescreen"] {
            var preferences = Preferences()
            preferences.appTheme = .light; preferences.lightTheme = name
            let text = try String(contentsOf: System.checkout.appendingPathComponent("Vendor/Term/Resources/ghostty/themes/" + name), encoding: .utf8)
            ChatThemeStore.shared.current = ChatTheme(config: SwiftEngine.parse(text, dark: false), preferences: preferences)
            try await TestSupport.pause(for: .milliseconds(300))
            try await capture(window, "scheme-" + name.lowercased().replacingOccurrences(of: " ", with: "-"))
        }
    }

    /// Nothing committed yet, nothing matching, nothing uncommitted, and a log that failed.
    func testEmptyHistoriesSaySo() async throws {
        let session = session()
        session.selectedCommit = nil
        session.status = GitStatus(branch: "main", changes: [], loadedAt: now)
        session.log = GitLog(commits: [], exhausted: true, scope: .branch, filter: "", loadedAt: now)
        let window = try window(session)
        try await appears("git-commits-empty", in: window)
        session.log = nil
        session.logError = "fatal: bad object HEAD"
        try await appears("git-commits-error", in: window)
        window.orderOut(nil)
    }

    /// Double ⌃D leaves files from the log as it does from the Files list: a tab with no agent shows its terminal.
    func testControlDTwiceShowsTheTerminal() async throws {
        let files = TerminalRuntime.shared.files
        let session = self.session(files.session(for: System.uuid()))
        session.visible = true
        defer { session.visible = false; files.forget(session.id) }
        let window = try window(session)
        try await appears("git-commits-list", in: window)
        session.focusRequest = System.uuid()
        try await TestSupport.pause(for: .milliseconds(200))
        func controlD() throws {
            let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .control, timestamp: 0,
                                                       windowNumber: window.windowNumber, context: nil, characters: "\u{4}",
                                                       charactersIgnoringModifiers: "d", isARepeat: false, keyCode: 2))
            window.sendEvent(event)
        }
        try controlD()
        XCTAssertEqual(files.mode(for: session.id), .files, "one ⌃D only arms")
        try controlD()
        try await TestSupport.eventually(diagnostic: "still \(files.mode(for: session.id))") {
            files.mode(for: session.id) == .terminal
        }
    }

    func testScrollingNearTheEndAsksForAnotherPage() async throws {
        let session = self.session()
        session.status = nil
        session.selectedCommit = nil
        session.commitDetail = nil
        session.trunkKnown = []
        func page(_ count: Int, exhausted: Bool) -> GitLog {
            var commits: [GitCommit] = []
            for index in 0..<count {
                let short = String(format: "%07x", index + 1), parent = String(format: "%07x", index + 2)
                let parents: [String] = index + 1 < count ? [parent] : []
                commits.append(commit(short, "Commit number \(index + 1)", parents.first, hours: Double(index) / 6))
            }
            return GitLog(commits: commits, exhausted: exhausted, scope: .branch, filter: "", loadedAt: now)
        }
        session.logScope = .branch
        session.log = page(200, exhausted: false)
        session.logWanted = 200
        let window = try window(session)
        try await appears("git-commit-0000001", in: window)
        XCTAssertEqual(session.logWanted, 200, "the first rows ask for nothing")

        func scrollToEnd() throws {
            let root = try XCTUnwrap(window.contentView)
            root.layoutSubtreeIfNeeded()
            let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: root).max {
                ($0.documentView?.frame.height ?? 0) < ($1.documentView?.frame.height ?? 0)
            })
            let height = scroll.documentView?.frame.height ?? 0
            let bottom = max(0, height - scroll.contentView.bounds.height)
            scroll.contentView.scroll(to: NSPoint(x: 0, y: scroll.contentView.isFlipped ? bottom : 0))
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        try await TestSupport.eventually(diagnostic: "logWanted is \(session.logWanted)") {
            try scrollToEnd()
            return session.logWanted == 400
        }
        // Rows appearing again before the page arrives ask for nothing more.
        try scrollToEnd()
        try await TestSupport.pause(for: .milliseconds(300))
        XCTAssertEqual(session.logWanted, 400)

        session.log = page(400, exhausted: false)
        try await TestSupport.eventually(diagnostic: "logWanted is \(session.logWanted)") {
            try scrollToEnd()
            return session.logWanted == 600
        }
        session.log = page(450, exhausted: true)
        try scrollToEnd()
        try await TestSupport.pause(for: .milliseconds(300))
        XCTAssertEqual(session.logWanted, 600, "an exhausted log asks for nothing")
    }

    func testResolvingAnotherFolderShowsASpinnerNotTheLastLog() async throws {
        let session = session(), window = try window(session)
        try await appears("git-commits-list", in: window)
        session.gitResolving = true
        try await appears("git-commits-resolving", in: window)
        try await TestSupport.eventually(diagnostic: "the last log still shows") { frames("git-commits-list", window).isEmpty }
        session.gitResolving = false
        try await appears("git-commits-list", in: window)
    }

    func testFilesThatDoNotLoadOfferARetry() async throws {
        let session = session()
        session.commitDetail = nil
        session.commitDetailError = "fatal: bad object c28855c"
        let window = try window(session)
        try await appears("git-commit-files-error", "git-commit-files-retry", in: window)
        XCTAssertTrue(frames("git-commit-files-loading", window).isEmpty)
        session.commitDetailError = nil
        try await appears("git-commit-files-loading", in: window)
    }

    /// Another branch's tagged commits: the filter names what shows, and the uncommitted row (HEAD's changes) gives way.
    func testAFilteredLogNamesItsFilterWithoutTheUncommittedRow() async throws {
        let session = session()
        session.gitRefs.append(GitRefRecord(refname: "refs/heads/feat/signatures", hash: hash("5f4c2d8"), head: false,
                                            ref: GitRef(name: "feat/signatures", kind: .branch, current: false)))
        let window = try window(session)
        try await appears("git-commits-uncommitted", in: window)
        session.showLog(scope: .branch, ref: "refs/heads/feat/signatures", tagged: true)
        let tagged = (session.log?.commits ?? []).filter { $0.refs.contains { $0.kind == .tag } }
        session.log = GitLog(commits: tagged, exhausted: true, scope: .branch, filter: "", loadedAt: now, ref: "refs/heads/feat/signatures", tagged: true)
        try await TestSupport.eventually(diagnostic: "the uncommitted row stayed") { frames("git-commits-uncommitted", window).isEmpty }
        XCTAssertTrue(PresentationTestSupport.accessibilityLabels("git-log-filter", in: window).contains("Tags · feat/signatures"))
        session.log = GitLog(commits: [], exhausted: true, scope: .branch, filter: "", loadedAt: now, ref: "refs/heads/feat/signatures", tagged: true)
        try await TestSupport.eventually { PresentationTestSupport.accessibilityLabels("git-commits-empty", in: window).contains { $0.contains("No tagged commits") } }
    }

    /// The author's button says who made the commit and who committed it, the age's when, the signature's what it says: the
    /// log knows all three, the loaded detail none of them.
    func testTheRowsButtonsSayWhoWhenAndTheSignature() async throws {
        let session = session()
        // An older day in words, and the author's own time under it: the date panel's longest lines.
        session.log?.commits[0].date = now.addingTimeInterval(-18 * 86_400)
        session.log?.commits[0].zone = "+0530"
        session.log?.commits[0].signature = .gpg
        session.log?.commits[0].committer = GitPerson(name: "Robin Example", email: "robin@example.com", date: now, zone: "+0200")
        session.signatureChecks[hash("c28855c")] = GitSignatureCheck(verdict: .good(certified: true), kind: .gpg,
                                                                     signer: "Sam Example <sam@example.com>", key: "0123456789ABCDEF")
        let window = try window(session, width: 1300, height: 800)
        var shownText = ""
        func panel(_ button: String, _ identifier: String) async throws -> [String] {
            try await appears(button, in: window)
            let frame = try XCTUnwrap(frames(button, window).first)
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: frame.midX, y: frame.midY))
            var said: [String] = []
            shownText = ""
            try await TestSupport.eventually(diagnostic: "\(button) opened nothing") {
                said = (window.childWindows ?? []).flatMap { PresentationTestSupport.accessibilityLabels(identifier, in: $0) }
                return !said.isEmpty
            }
            if let shown = window.childWindows?.first {
                shownText = try await PresentationTestSupport.capture(shown, named: "git-info-" + identifier, in: "files-audit").text()
            }
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: frame.midX, y: frame.midY))
            try await TestSupport.eventually(diagnostic: "the panel stayed") { window.childWindows?.isEmpty ?? true }
            return said
        }
        let committer = try await panel("git-commit-author-info", "git-commit-info-committer-email")
        XCTAssertEqual(committer, ["robin@example.com"])
        XCTAssertFalse(shownText.contains("Copy"), "nothing but text, which can be selected: \(shownText)")
        let written = try await panel("git-commit-date-info", "git-commit-info-written")
        XCTAssertTrue(written.first?.hasPrefix("Written, ") == true && written.first?.contains(" at ") == true, "\(written)")
        XCTAssertTrue(shownText.contains("GMT+5") && shownText.contains("18 days ago"), "cut: \(shownText)")
        XCTAssertFalse(shownText.contains("…") || shownText.contains("..."), "cut: \(shownText)")
        let committed = try await panel("git-commit-date-info", "git-commit-info-committed")
        XCTAssertTrue(committed.first?.hasPrefix("Committed, ") == true, "\(committed)")
        let signature = try await panel("git-commit-signature-info", "git-commit-signature")
        XCTAssertTrue(signature.contains { $0.contains("0123456789ABCDEF") }, "\(signature)")
    }

    /// A diff shows only under its commit and path, and the whole file is a click away.
    func testADiffShowsOnlyUnderItsCommitAndPath() async throws {
        let session = session(), window = try window(session, width: 1300, height: 800)
        session.openFile(files[0])
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: hash("b17e2a4"), path: files[0].path),
                                          diff: GitDiff(path: files[0].path, text: GitUncommittedPresentationTests.billingDiff))
        try await appears("git-overview-code", "git-commit-diff-loading", in: window)
        XCTAssertTrue(frames("git-diff-hunk-0", window).isEmpty, "the other commit's diff showed")
        answer(session)
        try await appears("git-diff-hunk-0", "git-diff-mode-source", in: window)
        try await click("git-diff-mode-source", in: window) { session.diffMode == .source }
    }
}
