import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// The Commits tab as its mockup draws it, hosted in `FilesView` (its header line shares the files
/// header's row) over a fake source with the mockup's log, status and detail set directly (the git data layer is not
/// under test): read back by OCR and accessibility, then clicked and scrolled.
@MainActor
final class GitCommitsPresentationTests: RecordedCase {
    /// The clock's now when the case starts (XCTest makes every case's instance before the run): the rows and the
    /// detail read their ages from the clock as they draw.
    private lazy var now = System.date()

    private func hash(_ short: String) -> String { short + String(repeating: "0", count: 40 - short.count) }

    private func commit(_ short: String, _ subject: String, parents: [String], ago: TimeInterval, refs: [GitRef] = [],
                        body: String = "") -> GitCommit {
        GitCommit(hash: hash(short), parents: parents.map(hash), subject: subject, body: body, author: "Sam Example",
                  email: "sam@example.com", date: now.addingTimeInterval(-ago), refs: refs)
    }

    /// F4a's log: main with a merged two-commit branch, origin/main two behind, a tag further down.
    private var mockupCommits: [GitCommit] {
        let minute: TimeInterval = 60, hour: TimeInterval = 3_600, day: TimeInterval = 86_400
        return [
            commit("c28855c", "Make webhook retries idempotent", parents: ["b17e2a4"], ago: 35 * minute,
                   refs: [GitRef(name: "main", kind: .branch, current: true)],
                   body: "Stripe retries the same event with a new attempt counter, so a counter-based guard double-processes. Key on the event id instead and remember it for a day."),
            commit("b17e2a4", "Keep the retry queue bounded", parents: ["a93f0d1"], ago: 50 * minute),
            commit("a93f0d1", "Merge branch 'feat/webhook-signatures'", parents: ["9d0c3b2", "8e21f47"], ago: 3 * hour,
                   refs: [GitRef(name: "origin/main", kind: .remote, current: false)]),
            commit("8e21f47", "Verify webhook signatures before parsing", parents: ["6b5a9e3"], ago: 4 * hour,
                   refs: [GitRef(name: "feat/webhook-signatures", kind: .branch, current: false)]),
            commit("9d0c3b2", "Bump stripe to 14.2", parents: ["5f4c2d8"], ago: 5 * hour),
            commit("6b5a9e3", "Add the raw-body middleware", parents: ["5f4c2d8"], ago: 7 * hour),
            commit("5f4c2d8", "Reorganize routes by domain", parents: ["4a3b1c7"], ago: day),
            commit("4a3b1c7", "Use pnpm 9 in CI", parents: ["3c2d9e6"], ago: 2 * day,
                   refs: [GitRef(name: "v2.4.0", kind: .tag, current: false)]),
            commit("3c2d9e6", "Show plan limits on the usage card", parents: ["2b1e8f5"], ago: 2 * day + hour),
            commit("2b1e8f5", "Note 2.4.0 changes in CHANGELOG", parents: ["1a9f7d4"], ago: 4 * day),
            commit("1a9f7d4", "Initial billing route", parents: [], ago: 6 * day),
        ]
    }

    private func mockupSession(_ session: FilesSession = FilesSession(id: System.uuid())) -> FilesSession {
        let source = FakeFilesSource.mockupAPI()
        session.home = source.home
        session.availability = .available(source)
        session.git = .repository(GitRepository(root: "/Users/ivan/src/api"))
        session.tab = .commits
        session.status = GitStatus(branch: "main", head: "c28855c", upstream: "origin/main", ahead: 2, changes: [
            GitChange(path: "src/routes/chat.ts", kind: .modified, area: .staged, additions: 3, deletions: 0),
            GitChange(path: "src/routes/billing.ts", kind: .modified, area: .unstaged, additions: 8, deletions: 5),
            GitChange(path: "src/lib/db.ts", kind: .modified, area: .unstaged, additions: 1, deletions: 0),
            GitChange(path: "tests/idempotency.test.ts", kind: .untracked, area: .untracked, additions: 14, deletions: 0),
        ], loadedAt: now)
        let commits = mockupCommits
        session.logScope = .all
        session.log = GitLog(commits: commits, exhausted: true, scope: .all, filter: "", loadedAt: now)
        session.selectedCommit = commits[0].hash
        session.commitDetail = GitCommitDetail(commit: commits[0], files: [
            GitChange(path: "src/routes/billing.ts", kind: .modified, area: .staged, additions: 8, deletions: 5),
            GitChange(path: "src/lib/db.ts", kind: .modified, area: .staged, additions: 3, deletions: 0),
            GitChange(path: "CHANGELOG.md", kind: .modified, area: .staged, additions: 1, deletions: 0),
        ])
        return session
    }

    /// `inset`: the width of the pane's controls the header ends with, as `TerminalContentView` puts its mode switch there.
    private func window(_ session: FilesSession, width: CGFloat = 1180, height: CGFloat = 700,
                        inset: CGFloat = 0) throws -> NSWindow {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: height), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: FilesView(session: session)
            .environment(\.filesHeaderAccessory, inset > 0 ? AnyView(Color.clear.frame(width: inset, height: 1)) : nil)
            .environment(\.appTypography, AppTypography())
            .preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        addTeardownBlock { @MainActor in try await AppReplay.retire {
            window.orderOut(nil)
            window.contentView = nil
        } }
        return window
    }

    /// Waits until OCR reads every text.
    private func read(_ texts: [String], in window: NSWindow, named name: String,
                      file: StaticString = #filePath, line: UInt = #line) async throws {
        var snapshot: PresentationTestSupport.Snapshot?
        try await TestSupport.eventually(timeout: .seconds(20), file: file, line: line,
                                         diagnostic: "OCR did not read \(texts): \((try? snapshot?.text()) ?? "")") {
            let capture = try await PresentationTestSupport.capture(window, named: name, in: "files-audit")
            snapshot = capture
            return try texts.allSatisfy { try capture.reads([$0]) }
        }
    }

    /// Waits until the element with `identifier` says `label` (the text as drawn, which OCR may misread).
    private func says(_ label: String, _ identifier: String, in window: NSWindow,
                      file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(file: file, line: line, diagnostic:
            "\(identifier) said \(PresentationTestSupport.accessibilityLabels(identifier, in: window)), not \(label)") {
            PresentationTestSupport.accessibilityLabels(identifier, in: window).contains { $0.contains(label) }
        }
    }

    private func frame(_ identifier: String, in window: NSWindow, file: StaticString = #filePath,
                       line: UInt = #line) async throws -> NSRect {
        var frames: [NSRect] = []
        try await TestSupport.eventually(file: file, line: line, diagnostic: "No element \(identifier)") {
            frames = PresentationTestSupport.accessibilityFrames(identifier, in: window)
            return !frames.isEmpty
        }
        return try XCTUnwrap(frames.first, file: file, line: line)
    }

    private func centre(of identifier: String, in window: NSWindow, file: StaticString = #filePath,
                        line: UInt = #line) async throws -> NSPoint {
        let frame = try await frame(identifier, in: window, file: file, line: line)
        return NSPoint(x: frame.midX, y: frame.midY)
    }

    /// Clicks the element once as a user does (the pointer moved over it first), then waits for `done`.
    private func click(_ identifier: String, in window: NSWindow, file: StaticString = #filePath, line: UInt = #line,
                       until done: @escaping @MainActor () -> Bool) async throws {
        let point = try await centre(of: identifier, in: window, file: file, line: line)
        try await PresentationTestSupport.hoverAndClick(window, at: point)
        try await TestSupport.eventually(file: file, line: line, diagnostic: "Clicking \(identifier) at \(point) did nothing") {
            done()
        }
    }

    private func key(_ characters: String, code: UInt16, in window: NSWindow) throws {
        let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                                                   windowNumber: window.windowNumber, context: nil, characters: characters,
                                                   charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code))
        window.sendEvent(event)
    }

    func testMockupHeaderRowsAndDetail() async throws {
        let session = mockupSession()
        let window = try window(session)
        // OCR reads "↑2" as "12": the chip's label below says it. The default list (35% of the window) cuts the
        // feature branch's chip in its middle ("feat/webho…-signatures").
        try await read(["api", "main", "All branches"], in: window, named: "git-commits-header")
        try await read(["Uncommitted changes", "4 files", "Keep the retry queue bounded", "Bump stripe to 14.2",
                        "Initial billing route", "feat/webho", "v2.4.0"], in: window, named: "git-commits-rows")
        try await read(["CHANGED FILES", "src/routes/billing.ts", "CHANGELOG.md", "Sam Example", "35 min ago"],
                       in: window, named: "git-commit-detail")
        try await says("Make webhook retries idempotent", "git-commit-subject", in: window)
        try await says("c28855c", "git-commit-hash", in: window)
        try await says("api · main · 2 ahead of origin/main", "files-location", in: window)
        try await says("11 loaded · all", "git-commits-footer-summary", in: window)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commit-show", in: window).isEmpty, "no git show")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-diff-copy", in: window).isEmpty, "no copy button")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commit-committer", in: window).isEmpty,
                      "the author committed it")
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("git-commit-file-src/lib/db.ts", in: window).isEmpty)
        // The commit opens on its first file, as the mockup shows it.
        XCTAssertEqual(session.commitFile, "src/routes/billing.ts")

        // The files header's row (34 pt at the 12.5 design base) as on every tab: the tab's name, the repository and its
        // branch, the details' toggle at the trailing end; the list starts right under it, and its footer holds how much
        // is loaded, the search and the filter.
        let header = try await frame("files-header", in: window)
        let title = try await frame("files-tab-title", in: window)
        let crumbs = try await frame("files-location", in: window)
        let summary = try await frame("git-commits-footer-summary", in: window)
        let footer = try await frame("git-commits-footer", in: window)
        let search = try await frame("files-search", in: window)
        let filter = try await frame("git-log-filter", in: window)
        let toggle = try await frame("files-views-toggle", in: window)
        let list = try await frame("git-commits-list", in: window)
        XCTAssertEqual(header.height, AppTypography().expanded(34), accuracy: 0.5)
        XCTAssertLessThan(crumbs.maxX, toggle.minX)
        XCTAssertLessThan(summary.maxX, search.minX)
        XCTAssertLessThanOrEqual(search.maxX, filter.minX + 0.5, "the filter follows the search")
        XCTAssertEqual(search.midY, footer.midY, accuracy: 1)
        XCTAssertTrue(PresentationTestSupport.accessibilityLabels("git-log-filter", in: window).contains("All branches"))
        XCTAssertEqual(filter.midY, footer.midY, accuracy: 1)
        XCTAssertLessThanOrEqual(filter.maxX, footer.maxX + 0.5)
        XCTAssertGreaterThan(filter.width, 60, "a filter names what shows beside its glyph")
        XCTAssertLessThan(title.maxX, crumbs.minX)
        XCTAssertTrue(PresentationTestSupport.accessibilityLabels("files-tab-title", in: window).contains("Commits"))
        XCTAssertGreaterThan(toggle.maxX, header.maxX - 12 - 40, "the toggle sits at the trailing end")
        XCTAssertEqual(list.maxY, header.minY, accuracy: 1.5, "no second bar between the header and the list")
        XCTAssertTrue(PresentationTestSupport.accessibilityLabels("files-views-toggle", in: window).contains("Show one view"))

        // The search opens from its glyph.
        session.logFilter = "sam"
        _ = try await frame("git-commits-filter", in: window)
    }

    /// Another branch's tagged commits: the footer's filter is lit and names what shows, and the uncommitted
    /// row (HEAD's changes) gives way, as it does over the tagged commits of the checked-out branch.
    func testAFilteredLogNamesItsFilterWithoutTheUncommittedRow() async throws {
        let session = mockupSession()
        session.gitRefs = [GitRefRecord(refname: "refs/heads/main", hash: String(repeating: "c", count: 40), head: true,
                                        ref: GitRef(name: "main", kind: .branch, current: true)),
                           GitRefRecord(refname: "refs/heads/feat/webhook-signatures", hash: String(repeating: "8", count: 40),
                                        head: false, ref: GitRef(name: "feat/webhook-signatures", kind: .branch, current: false))]
        let window = try window(session)
        try await read(["Uncommitted changes"], in: window, named: "git-commits-unfiltered")
        session.showLog(scope: .branch, ref: "refs/heads/feat/webhook-signatures", tagged: true)
        let tagged = mockupCommits.filter { $0.refs.contains { $0.kind == .tag } }
        session.log = GitLog(commits: tagged, exhausted: true, scope: .branch, filter: "", loadedAt: now,
                             ref: "refs/heads/feat/webhook-signatures", tagged: true)
        // OCR reads the footer's "·" as "•": the filter's own label below says it. The tag chip's small "v" reads as either
        // case, so its version stands for it.
        try await read(["feat/webhook-signatures", "2.4.0", "1 loaded"], in: window, named: "git-commits-filtered")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commits-uncommitted", in: window).isEmpty,
                      "no uncommitted row over another branch's tags")
        XCTAssertTrue(PresentationTestSupport.accessibilityLabels("git-log-filter", in: window)
            .contains("Tags · feat/webhook-signatures"))

        // Nothing tagged on it: the note says so.
        session.log = GitLog(commits: [], exhausted: true, scope: .branch, filter: "", loadedAt: now,
                             ref: "refs/heads/feat/webhook-signatures", tagged: true)
        try await says("No tagged commits", "git-commits-empty", in: window)
    }

    func testNarrowHeaderKeepsTheControlsInside() async throws {
        let session = mockupSession()
        let inset: CGFloat = 70
        let window = try window(session, inset: inset)
        try await read(["All branches"], in: window, named: "git-commits-header-wide")
        for width: CGFloat in [600, 480, 360] {
            window.setContentSize(NSSize(width: width, height: 700))
            try await TestSupport.eventually(diagnostic: "the header did not settle at \(width) pt") {
                window.contentView?.layoutSubtreeIfNeeded()
                let toggle = PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first
                return toggle.map { $0.maxX <= width - 12 - inset + 0.5 } ?? false
            }
            let title = try await frame("files-tab-title", in: window)
            let place = try await frame("files-location", in: window)
            XCTAssertGreaterThanOrEqual(title.minX, 11.5, "nothing spills past the leading edge at \(width) pt")
            XCTAssertLessThanOrEqual(title.maxX, place.minX, "at \(width) pt")
        }
        _ = try await PresentationTestSupport.capture(window, named: "git-commits-header-narrow", in: "files-audit")
    }

    /// Double ⌃D leaves files from the log as it does from the Files list: a tab with no agent shows its terminal.
    func testControlDTwiceShowsTheTerminal() async throws {
        let files = TerminalRuntime.shared.files
        let session = mockupSession(files.session(for: System.uuid()))
        session.visible = true
        defer { session.visible = false; files.forget(session.id) }
        let window = try window(session)
        _ = try await frame("git-commits-list", in: window)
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

    func testClickingARowSelectsItAndTheUncommittedRowShowsItsFiles() async throws {
        let session = mockupSession()
        let window = try window(session)
        let bump = mockupCommits[4]
        try await click("git-commit-\(bump.short)", in: window) { session.selectedCommit == bump.hash }
        XCTAssertNil(session.commitFile, "the old commit's file is dropped until the new detail arrives")
        // The detail shows the log's row at once; its files wait for the data layer.
        try await says("Bump stripe to 14.2", "git-commit-subject", in: window)
        try await read(["Loading files"], in: window, named: "git-commit-loading-files")
        session.commitDetail = GitCommitDetail(commit: bump, files: [
            GitChange(path: "package.json", kind: .modified, area: .staged, additions: 1, deletions: 1),
        ])
        try await TestSupport.eventually { session.commitFile == "package.json" }

        // The uncommitted row is chosen like a commit: Commits stays, its files show beside the log.
        try await click("git-commits-uncommitted", in: window) { session.selectedCommit == FilesSession.uncommitted }
        XCTAssertEqual(session.tab, .commits)
        try await says("Uncommitted changes", "git-commit-subject", in: window)
        _ = try await frame("git-change-unstaged-src/routes/billing.ts", in: window)
        // The commit's detail fades out: no hash for what is not committed once it has.
        try await TestSupport.eventually(diagnostic: "the commit's hash stayed") {
            PresentationTestSupport.accessibilityFrames("git-commit-hash", in: window).isEmpty
        }
    }

    /// Narrow and short, there is one column: a chosen commit's detail takes the log's place, the header's name turned
    /// into a button back to it with the trail to the commit after it, and ↑↓ step through the log.
    func testANarrowViewShowsAChosenRowsDetailInTheLogsPlace() async throws {
        let session = mockupSession()
        session.selectedCommit = nil
        session.commitDetail = nil
        let window = try window(session, width: 360, height: 430)
        let bump = mockupCommits[4]
        try await click("git-commit-\(bump.short)", in: window) { session.selectedCommit == bump.hash }
        XCTAssertTrue(session.narrowDetail)
        try await says("api", "files-trail-repository", in: window)
        try await says(bump.short, "files-opened", in: window)
        try await says("Bump stripe to 14.2", "git-commit-subject", in: window)
        let back = try await frame("files-split-back", in: window)
        let hash = try await frame("git-commit-hash", in: window)
        XCTAssertGreaterThan(back.minY, hash.maxY, "the way back is the header's, over the detail")
        XCTAssertLessThan(hash.minX, 60, "the detail takes the whole width")
        let author = try await frame("git-commit-author", in: window)
        let trail = try await frame("files-trail-repository", in: window)
        try await click("files-step-next", in: window) { session.selectedCommit == self.mockupCommits[5].hash }
        try await says(mockupCommits[5].short, "files-opened", in: window)
        // The hash holds room for any seven digits: the author does not move from commit to commit.
        try await TestSupport.eventually(diagnostic: "the author moved") {
            PresentationTestSupport.accessibilityLabels("git-commit-hash", in: window).contains(self.mockupCommits[5].short)
        }
        let nextAuthor = try await frame("git-commit-author", in: window)
        XCTAssertEqual(nextAuthor.minX, author.minX, accuracy: 0.5)
        try await click("files-split-back", in: window) { !session.narrowDetail }
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("files-split-back", in: window).isEmpty }
        _ = try await frame("git-commit-\(mockupCommits[5].short)", in: window)
        // The mode's label is as wide drilled or not: the repository starts where the trail did. Under the
        // header the view is too short for both (FilesView.fitsBoth): no views button.
        let location = try await frame("files-location", in: window)
        XCTAssertEqual(location.minX, trail.minX, accuracy: 1)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).isEmpty)
    }

    /// On one column a commit's files take the whole pane, with no diff squeezed under them; a file opens its diff a
    /// level deeper, in their place at the pane's full height, where ↑ ↓ step through the files. The trail's commit
    /// returns to them, its repository and Back to the log.
    func testOneColumnOpensACommitsFileAtFullHeight() async throws {
        let session = mockupSession()
        let window = try window(session, width: 360, height: 430)
        let head = mockupCommits[0]
        try await click("git-commit-\(head.short)", in: window) { session.narrowDetail }
        _ = try await frame("git-commit-files", in: window)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-diff-header", in: window).isEmpty,
                      "the commit's level shows no diff")
        _ = try await PresentationTestSupport.capture(window, named: "git-commit-one-column", in: "files-audit")
        let text = "diff --git a/src/lib/db.ts b/src/lib/db.ts\n--- a/src/lib/db.ts\n+++ b/src/lib/db.ts\n@@ -1 +1 @@\n-a\n+b\n"
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: head.hash, path: "src/lib/db.ts"),
                                          diff: GitDiff(path: "src/lib/db.ts", text: text))
        try await click("git-commit-file-src/lib/db.ts", in: window) { session.drilledFile }
        XCTAssertEqual(session.commitFile, "src/lib/db.ts")
        _ = try await PresentationTestSupport.capture(window, named: "git-commit-file-level", in: "files-audit")
        let rows = try await frame("git-diff-rows", in: window)
        let back = try await frame("files-split-back", in: window)
        // Window coordinates run up: the diff starts right under the files header, which names the file and has its options,
        // and reaches the bottom.
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-diff-header", in: window).isEmpty, "one bar, not two")
        _ = try await frame("file-more", in: window)
        XCTAssertLessThan(back.minY - rows.maxY, 16, "right under the header: \(rows) under \(back)")
        XCTAssertLessThan(rows.minY, 8, "to the pane's foot: \(rows)")
        XCTAssertGreaterThan(rows.height, 430 * 0.6, "the diff takes the pane's height")
        try await TestSupport.eventually(diagnostic: "the commit's files stayed: \(PresentationTestSupport.accessibilityIdentifiers(in: window))") {
            PresentationTestSupport.accessibilityFrames("git-commit-files", in: window).isEmpty
        }
        try await says("db.ts", "files-opened", in: window)
        // No room for "2/3" here; the commit stays, to go back to.
        try await says(head.short, "files-trail-commit", in: window)
        // ↑ ↓ step through the commit's files here, not its commits.
        try await click("files-step-next", in: window) { session.commitFile == "CHANGELOG.md" }
        XCTAssertEqual(session.selectedCommit, head.hash)
        try await says("CHANGELOG.md", "files-opened", in: window)
        // The commit in the trail: its files.
        try await says(head.short, "files-trail-commit", in: window)
        try await click("files-trail-commit", in: window) { !session.drilledFile && session.narrowDetail }
        _ = try await frame("git-commit-files", in: window)
        // Back, from a file too: the log.
        try await click("git-commit-file-src/lib/db.ts", in: window) { session.drilledFile }
        try await click("files-split-back", in: window) { !session.narrowDetail }
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("files-split-back", in: window).isEmpty }
        // Another commit never opens on a file.
        session.narrowFile = true
        session.selectedCommit = mockupCommits[1].hash
        XCTAssertFalse(session.narrowFile)
    }

    /// The "…" of a commit's opened file: how the diff shows, what to copy, and the commit.
    func testAnOpenedFilesPanelHasItsOptionsAndItsCommit() async throws {
        let session = mockupSession()
        let head = mockupCommits[0], path = "src/lib/db.ts"
        let text = "diff --git a/\(path) b/\(path)\n--- a/\(path)\n+++ b/\(path)\n@@ -1 +1 @@\n-a\n+b\n"
        session.splitNarrow = true; session.narrowDetail = true; session.narrowFile = true
        session.commitFile = path
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: head.hash, path: path), diff: GitDiff(path: path, text: text))
        let file = try XCTUnwrap(GitOpenedFile(session))
        XCTAssertEqual([file.index, file.count], [1, 3])
        XCTAssertEqual(file.diff(session)?.text, text)
        let window = NSWindow(contentRect: NSRect(x: 160, y: 160, width: 340, height: 260), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: GitFileInfo(session: session, file: file)
            .frame(maxHeight: .infinity, alignment: .top).preferredColorScheme(.dark))
        addTeardownBlock { @MainActor in try await AppReplay.retire { window.close(); window.contentView = nil } }
        window.makeKeyAndOrderFront(nil)
        _ = try await frame("file-info-copy-diff", in: window)
        _ = try await frame("file-info-wrap", in: window)
        try await says(path, "file-info-copy-path-text", in: window)
        _ = try await PresentationTestSupport.capture(window, named: "git-file-info", in: "files-audit")
        try await click("git-diff-mode-source", in: window) { session.diffMode == .source }
    }

    /// Commits / api / the commit / its file, while the pane has room for them all.
    func testOneColumnTrailLeadsToACommitsFile() async throws {
        let session = mockupSession()
        let window = try window(session, width: 602, height: 430)
        let head = mockupCommits[0]
        try await click("git-commit-\(head.short)", in: window) { session.narrowDetail }
        try await click("git-commit-file-src/lib/db.ts", in: window) { session.drilledFile }
        try await says("api", "files-trail-repository", in: window)
        try await says(head.short, "files-trail-commit", in: window)
        try await says("db.ts", "files-opened", in: window)
        try await says("2 of 3", "files-opened-position", in: window)
        let places = [try await frame("files-split-back", in: window), try await frame("files-trail-repository", in: window),
                      try await frame("files-trail-commit", in: window), try await frame("files-opened", in: window)]
        for (before, after) in zip(places, places.dropFirst()) { XCTAssertLessThan(before.maxX, after.minX) }
        _ = try await PresentationTestSupport.capture(window, named: "git-commit-trail", in: "files-audit")
        try await click("files-trail-repository", in: window) { !session.narrowDetail }
    }

    func testADiffShowsOnlyUnderItsCommitAndPath() async throws {
        let session = mockupSession()
        let head = mockupCommits[0], other = mockupCommits[1]
        let text = "diff --git a/src/lib/db.ts b/src/lib/db.ts\n--- a/src/lib/db.ts\n+++ b/src/lib/db.ts\n@@ -1 +1 @@\n-a\n+b\n"
        // Another commit's diff of the same path is still in the slot: it is not shown as this one's.
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: other.hash, path: "src/routes/billing.ts"),
                                          diff: GitDiff(path: "src/routes/billing.ts", text: text))
        let window = try window(session)
        try await TestSupport.eventually { session.commitFile == "src/routes/billing.ts" }
        try await TestSupport.pause(for: .milliseconds(300))
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-diff", in: window).isEmpty,
                      "the other commit's diff showed")
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: head.hash, path: "src/routes/billing.ts"),
                                          diff: GitDiff(path: "src/routes/billing.ts", text: text))
        try await says("src/routes/billing.ts", "git-diff-path", in: window)
    }

    /// A signed commit's verdict beside the selected commit's author, and nothing of it in the log.
    func testSignedCommitsShowTheirSealAndTheSelectedVerdict() async throws {
        let session = mockupSession()
        let head = mockupCommits[0]
        session.log?.commits[0].signature = .gpg
        session.log?.commits[1].signature = .ssh
        let window = try window(session)
        try await says("Checking the GPG signature…", "git-commit-signature", in: window)
        session.signatureChecks[head.hash] = GitSignatureCheck(verdict: .good(certified: true), kind: .gpg,
                                                               signer: "Sam Example <sam@example.com>", key: "0123456789ABCDEF")
        try await says("Sam Example <sam@example.com> · GPG key ID: 0123456789ABCDEF", "git-commit-signature", in: window)
        try await read(["Sam Example", "Verified"], in: window, named: "git-commit-signature")
        // The seal sits beside the author, on the hash's line.
        let author = try await frame("git-commit-author", in: window)
        let seal = try await frame("git-commit-signature", in: window)
        XCTAssertEqual(seal.midY, author.midY, accuracy: 2)
        XCTAssertGreaterThan(seal.minX, author.maxX)
        // The log says nothing of signatures. Each row reads as one element for VoiceOver.
        for commit in mockupCommits.prefix(2) {
            let row = PresentationTestSupport.accessibilityLabels("git-commit-\(commit.short)", in: window)
            XCTAssertFalse(row.isEmpty)
            XCTAssertFalse(row.contains { $0.contains("Signed") || $0.contains("Verified") || $0.contains("GPG") }, "\(row)")
        }
    }

    /// The line over the diff drags: the summary and files take the height chosen, the tab and every tab without one
    /// keep it, and a double-click returns to the default (a third of the pane at most).
    func testTheLineOverTheDiffDragsAndADoubleClickResetsIt() async throws {
        let session = mockupSession()
        let files = TerminalRuntime.shared.files
        let remembered = files.lastDetailSummaryHeight
        files.lastDetailSummaryHeight = nil
        addTeardownBlock { @MainActor in try await AppReplay.retire { files.lastDetailSummaryHeight = remembered } }
        let window = try window(session)
        _ = try await frame("git-commit-hash", in: window)
        let root = try XCTUnwrap(window.contentView)
        func strip() -> GitDetailDividerView? {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: GitDetailDividerView.self, in: root).first
        }
        var found: GitDetailDividerView?
        try await TestSupport.eventually(diagnostic: "no divider over the diff") {
            found = strip()
            return (found?.split?.top ?? 0) > 0
        }
        let divider = try XCTUnwrap(found)
        let top = try XCTUnwrap(divider.split?.top)
        let height = try XCTUnwrap(divider.split?.height)
        XCTAssertLessThanOrEqual(top, max(height / 3, GitCommitDetailStack.defaultSummary).rounded(), "a third at most")
        let line = divider.convert(divider.bounds, to: nil)
        func lineY() -> CGFloat? { strip().map { $0.convert($0.bounds, to: nil).midY } }
        func mouse(_ type: NSEvent.EventType, _ y: CGFloat, clicks: Int = 1) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(with: type, location: NSPoint(x: line.midX, y: y), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                eventNumber: 0, clickCount: clicks, pressure: type == .leftMouseUp ? 0 : 1))
        }

        // Up 60 pt (the window's y grows upward): the summary 60 pt shorter, the diff 60 pt taller.
        let rise = min(60, top - GitCommitDetailStack.minimumSummary)
        window.sendEvent(try mouse(.leftMouseDown, line.midY))
        window.sendEvent(try mouse(.leftMouseDragged, line.midY + rise))
        window.sendEvent(try mouse(.leftMouseUp, line.midY + rise))
        XCTAssertEqual(session.detailSummaryHeight, top - rise)
        XCTAssertEqual(files.lastDetailSummaryHeight, top - rise, "every tab without a height of its own")
        try await TestSupport.eventually(diagnostic: "the line stayed at \(lineY() ?? 0)") {
            abs((lineY() ?? 0) - (line.midY + rise)) < 1
        }

        // A double-click: the default again.
        let moved = line.midY + rise
        window.sendEvent(try mouse(.leftMouseDown, moved, clicks: 2))
        window.sendEvent(try mouse(.leftMouseUp, moved, clicks: 2))
        XCTAssertNil(session.detailSummaryHeight)
        XCTAssertNil(files.lastDetailSummaryHeight)
        try await TestSupport.eventually(diagnostic: "the line did not return") { abs((lineY() ?? 0) - line.midY) < 1 }
    }

    /// A commit someone else committed, or committed later than it was written, says so under the author.
    func testACommitterOtherThanTheAuthorShowsUnderTheAuthor() async throws {
        let session = mockupSession()
        let head = mockupCommits[0]
        session.log?.commits[0].committer = GitPerson(name: head.author, email: head.email, date: head.date, zone: "+0000")
        let window = try window(session)
        try await says("Make webhook retries idempotent", "git-commit-subject", in: window)
        // The summary starts short: More shows the whole message, the refs and the committer.
        let more = try await frame("git-commit-more", in: window)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: more.midX, y: more.midY))
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("git-commit-more", in: window).isEmpty }
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commit-committer", in: window).isEmpty)
        session.log?.commits[0].committer = GitPerson(name: "Robin Example", email: "robin@example.com",
                                                      date: head.date.addingTimeInterval(20 * 60), zone: "+0200")
        try await says("Committed by Robin Example · 15 min ago", "git-commit-committer", in: window)
        try await read(["Committed by Robin Example"], in: window, named: "git-commit-committer")
    }

    /// Refs past their share of a narrow list fold into a count rather than crowding out the subject.
    func testManyRefsFoldIntoACount() async throws {
        let session = mockupSession()
        session.log?.commits[0].refs = [GitRef(name: "main", kind: .branch, current: true),
                                        GitRef(name: "origin/main", kind: .remote, current: false),
                                        GitRef(name: "origin/release-candidate-2026-10-18-main", kind: .remote, current: false),
                                        GitRef(name: "origin/feature-with-a-very-long-name", kind: .remote, current: false)]
        let window = try window(session)
        let head = "git-commit-\(mockupCommits[0].short)"
        try await TestSupport.eventually(diagnostic: "\(PresentationTestSupport.accessibilityLabels(head, in: window))") {
            PresentationTestSupport.accessibilityLabels(head, in: window).contains { $0.contains(" more: ") }
        }
        try await read(["Make webhook"], in: window, named: "git-commits-many-refs")
    }

    /// Source shows the whole file as the commit left it, not only the lines its diff holds: git's patch of the file
    /// with all of it as context.
    func testSourceShowsTheFileAsTheCommitLeftIt() async throws {
        // A real repository whose commit changed line 30 of 40: Source asks the helper for the file as the commit left it.
        let repo = try await GitRepo.make(), path = "src/routes/billing.ts"
        try await repo.write(path, (1...40).map { $0 == 30 ? "old line\n" : "unchanged line \($0)\n" }.joined())
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Initial billing route", at: 1_759_000_000)
        try await repo.write(path, (1...40).map { $0 == 30 ? "changed line 30\n" : "unchanged line \($0)\n" }.joined())
        try await repo.git("commit", "-q", "-a", "-m", "Make webhook retries idempotent", at: 1_760_000_000)
        let hash = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        let session = mockupSession()
        session.availability = .available(HelperFilesSource(endpoint: .local, home: System.home.path, hostLabel: nil))
        session.git = .repository(GitRepository(root: repo.path))
        let mockup = mockupCommits[0]
        let head = GitCommit(hash: hash, parents: mockup.parents, subject: mockup.subject, body: mockup.body, author: mockup.author,
                             email: mockup.email, date: mockup.date, refs: mockup.refs)
        session.log = GitLog(commits: [head] + mockupCommits.dropFirst(), exhausted: true, scope: .all, filter: "", loadedAt: now)
        session.selectedCommit = hash
        session.commitDetail = GitCommitDetail(commit: head, files: [GitChange(path: path, kind: .modified, area: .staged, additions: 1, deletions: 1)])
        let header = "diff --git a/\(path) b/\(path)\n--- a/\(path)\n+++ b/\(path)\n"
        session.commitFile = path
        session.commitDiff = GitDiffState(key: GitCommitsText.diffKey(hash: hash, path: path), diff: GitDiff(
            path: path, text: header + "@@ -27,7 +27,7 @@\n unchanged line 27\n unchanged line 28\n unchanged line 29\n"
                + "-old line\n+changed line 30\n unchanged line 31\n unchanged line 32\n unchanged line 33\n"))
        let window = try window(session)
        try await click("git-diff-mode-source", in: window, until: { session.diffMode == .source })
        try await TestSupport.eventually(diagnostic: "Source shows only the diff's lines") {
            !PresentationTestSupport.accessibilityFrames("git-diff-source-line-1", in: window).isEmpty
        }
        try await read(["unchanged line 1", "unchanged line 2"], in: window, named: "git-commit-source")
    }

    func testDetailErrorOffersARetryInsteadOfLoading() async throws {
        let session = mockupSession()
        session.commitDetail = nil
        session.commitDetailError = "fatal: bad object c28855c"
        let window = try window(session)
        try await read(["fatal: bad object", "Try again"], in: window, named: "git-commit-detail-error")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commit-files-loading", in: window).isEmpty)
        _ = try await frame("git-commit-files-retry", in: window)
        session.commitDetailError = nil
        try await read(["Loading files"], in: window, named: "git-commit-detail-loading")
    }

    func testResolvingAnotherFolderShowsASpinnerNotTheLastLog() async throws {
        let session = mockupSession()
        let window = try window(session)
        _ = try await frame("git-commits-list", in: window)
        session.gitResolving = true
        try await TestSupport.eventually(diagnostic: "the last log still shows") {
            PresentationTestSupport.accessibilityFrames("git-commits-list", in: window).isEmpty
                && PresentationTestSupport.accessibilityFrames("git-commit-detail", in: window).isEmpty
        }
        let snapshot = try await PresentationTestSupport.capture(window, named: "git-commits-resolving", in: "files-audit")
        XCTAssertFalse(try snapshot.reads(["Keep the retry queue bounded"]), "no stale rows while the repository resolves")
        session.gitResolving = false
        _ = try await frame("git-commits-list", in: window)
    }

    func testReturnUnderTheNarrowWidthKeepsTheKeyboardInTheList() async throws {
        let session = mockupSession()
        let window = try window(session, width: 560, height: 430)
        _ = try await frame("git-commits-list", in: window)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-commit-detail", in: window).isEmpty,
                      "no detail on one column")
        session.focusRequest = System.uuid()
        try await TestSupport.pause(for: .milliseconds(200))
        try key("\r", code: 36, in: window)
        try key("\u{F701}", code: 125, in: window)
        try await TestSupport.eventually(diagnostic: "↓ after ⏎ went nowhere: \(String(describing: session.selectedCommit))") {
            session.selectedCommit == self.mockupCommits[1].hash
        }
    }

    func testScrollingNearTheEndAsksForAnotherPage() async throws {
        let session = mockupSession()
        session.status = nil
        session.selectedCommit = nil
        session.commitDetail = nil
        func page(_ count: Int, exhausted: Bool) -> GitLog {
            var commits: [GitCommit] = []
            for index in 0..<count {
                let short = String(format: "%07x", index + 1), parent = String(format: "%07x", index + 2)
                let parents: [String] = index + 1 < count ? [parent] : []
                commits.append(commit(short, "Commit number \(index + 1)", parents: parents, ago: Double(index) * 600))
            }
            return GitLog(commits: commits, exhausted: exhausted, scope: .branch, filter: "", loadedAt: now)
        }
        session.logScope = .branch
        session.log = page(200, exhausted: false)
        session.logWanted = 200
        let window = try window(session)
        try await read(["Commit number 1", "scroll for more"], in: window, named: "git-commits-page")
        try await says("200 loaded · scroll for more", "git-commits-footer-summary", in: window)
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
        try await says("450 loaded · all", "git-commits-footer-summary", in: window)
        try scrollToEnd()
        try await TestSupport.pause(for: .milliseconds(300))
        XCTAssertEqual(session.logWanted, 600, "an exhausted log asks for nothing")
    }
}
