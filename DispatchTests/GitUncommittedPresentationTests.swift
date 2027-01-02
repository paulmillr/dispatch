import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// An uncommitted file opened in Commits: its diff's folds and gaps, the whole file, a binary's and a cut diff's words, hosted
/// in `FilesView` with a fake source and the log, status and diff the git data
/// layer would leave in the session, read back by OCR and accessibility. Desktop cases: they open windows.
@MainActor
final class GitUncommittedPresentationTests: RecordedCase {
    private let root = "/Users/ivan/src/api"
    private let billingID = "unstaged:src/routes/billing.ts"

    /// `git diff -- src/routes/billing.ts` (-U3, recorded from real git) in the mockup's spirit: +8 −5 over three
    /// hunks with unmodified lines left out between them (3, then 4), the second hunk holding a run of five
    /// unmodified lines between its changes (three of them fold).
    static let billingDiff = """
        diff --git a/src/routes/billing.ts b/src/routes/billing.ts
        index 38a20787..02dde1d4 100644
        --- a/src/routes/billing.ts
        +++ b/src/routes/billing.ts
        @@ -1,4 +1,5 @@
         import { stripe } from '../lib/stripe'
        +import { db } from '../lib/db'
         import type { WebhookEvent } from '../types'
         
         const RETRIES = 3
        @@ -8,14 +9,16 @@ const REGION = 'eu'
         // Stripe calls this for every event on the account.
         export async function handleWebhook(raw: string, signature: string) {
           const event = stripe.webhooks.constructEvent(raw, signature, process.env.STRIPE_SECRET!)
        -  const attempt = Number(event.request?.idempotency_key ?? 0)
        -  if (attempt > 0) return { status: 200, body: 'retry' }
        +  // Stripe retries with a new attempt counter; key on the event id instead.
        +  const seen = await db.find('webhook_seen', event.id)
        +  if (seen) return { status: 200, body: 'duplicate' }
        +  await db.put('webhook_seen', event.id, { at: Date.now() })
           switch (event.type) {
             case 'invoice.paid':
               await markPaid(event.data.object as WebhookEvent['invoice'])
               break
             case 'invoice.failed':
        -      await markFailed(event.data.object as WebhookEvent['invoice'])
        +      await markFailed(event.data.object as WebhookEvent['invoice'], { retry: false })
               break
             case 'customer.created':
               await welcome(event.data.object as WebhookEvent['customer'])
        @@ -26,6 +29,6 @@ export async function handleWebhook(raw: string, signature: string) {
             default:
               break
           }
        -  metrics.increment('webhook')
        -  return { status: 200 }
        +  metrics.increment('webhook.ok')
        +  return { status: 200, body: 'ok' }
         }

        """

    /// The F3a status: chat.ts staged, billing.ts and db.ts unstaged, the idempotency test untracked.
    static func mockupStatus() -> GitStatus {
        GitStatus(branch: "main", head: "3f2c1a0", upstream: "origin/main", changes: [
            GitChange(path: "src/routes/chat.ts", kind: .modified, area: .staged, additions: 3, deletions: 0),
            GitChange(path: "src/routes/billing.ts", kind: .modified, area: .unstaged, additions: 8, deletions: 5),
            GitChange(path: "src/lib/db.ts", kind: .modified, area: .unstaged, additions: 1, deletions: 0),
            GitChange(path: "tests/idempotency.test.ts", kind: .untracked, area: .untracked, additions: 14, deletions: 0),
        ], loadedAt: Date(timeIntervalSince1970: 1_760_700_000))
    }

    private func mockupSession() -> FilesSession {
        let source = FakeFilesSource.mockupAPI()
        let session = FilesSession(id: System.uuid())
        session.home = source.home
        session.availability = .available(source)
        session.pinnedRoot = root
        session.tab = .commits
        session.git = .repository(GitRepository(root: root))
        session.status = Self.mockupStatus()
        let head = GitCommit(hash: "3f2c1a0" + String(repeating: "0", count: 33), parents: [], subject: "Initial billing route",
                             body: "", author: "Sam Example", email: "sam@example.com",
                             date: Date(timeIntervalSince1970: 1_760_600_000),
                             refs: [GitRef(name: "main", kind: .branch, current: true)])
        session.log = GitLog(commits: [head], exhausted: true, scope: .branch, filter: "",
                             loadedAt: Date(timeIntervalSince1970: 1_760_700_000))
        session.selectedCommit = FilesSession.uncommitted
        session.changesSelection = billingID
        session.fileOpened = true
        session.changesDiff = GitDiffState(key: billingID, diff: GitDiff(path: "src/routes/billing.ts", text: Self.billingDiff))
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

    /// Waits until OCR reads each text (or one of its variants), then returns the snapshot that did.
    @discardableResult
    private func read(_ texts: [[String]], in window: NSWindow, named name: String,
                      file: StaticString = #filePath, line: UInt = #line) async throws -> PresentationTestSupport.Snapshot {
        var snapshot: PresentationTestSupport.Snapshot?
        var missing: [String] = []
        try await TestSupport.eventually(timeout: .seconds(20), file: file, line: line,
                                         diagnostic: "OCR did not read \(missing): \((try? snapshot?.text()) ?? "")") {
            let capture = try await PresentationTestSupport.capture(window, named: name, in: "files-audit",
                                                                     published: snapshot != nil)
            snapshot = capture
            missing = try texts.filter { try !capture.reads($0) }.map { $0[0] }
            return missing.isEmpty
        }
        return try XCTUnwrap(snapshot, file: file, line: line)
    }

    private func frame(_ identifier: String, in window: NSWindow, file: StaticString = #filePath,
                       line: UInt = #line) async throws -> NSRect {
        var found: NSRect?
        try await TestSupport.eventually(file: file, line: line, diagnostic: "No \(identifier) on screen") {
            found = PresentationTestSupport.accessibilityFrames(identifier, in: window).first
            return found != nil
        }
        return try XCTUnwrap(found, file: file, line: line)
    }

    /// Clicks `identifier` until `done` holds. The test VM's desktop sometimes drops a synthesized click on a SwiftUI
    /// button in a window that is not frontmost; every click here is idempotent, so another is safe.
    private func click(_ identifier: String, in window: NSWindow, until done: @escaping @MainActor () -> Bool,
                       diagnostic: @escaping @MainActor () -> String = { "" },
                       file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(timeout: .seconds(10), file: file, line: line,
                                         diagnostic: "\(identifier) clicked without effect. \(diagnostic())") {
            if done() { return true }
            guard let frame = PresentationTestSupport.accessibilityFrames(identifier, in: window).first else { return false }
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: frame.midX, y: frame.midY))
            return done()
        }
    }

    /// The colour at `point`, moved inside the window and clear of its scrollers: rows run as wide as the widest line.
    private func color(at point: NSPoint, in snapshot: PresentationTestSupport.Snapshot, window: NSWindow) throws -> NSColor {
        let bounds = try XCTUnwrap(window.contentView).bounds
        let point = NSPoint(x: min(point.x, bounds.maxX - 30), y: point.y)
        let scale = CGFloat(snapshot.bitmap.pixelsHigh) / bounds.height
        return try XCTUnwrap(snapshot.bitmap.colorAt(x: Int(point.x * scale), y: Int((bounds.height - point.y) * scale))?
            .usingColorSpace(.sRGB))
    }

    // MARK: Cases

    func testFoldOpensOnClick() async throws {
        let session = mockupSession()
        let window = try window(session, height: 1000)
        // Five unmodified lines between the second hunk's changes: one stays beside each change, three fold.
        let presentation = GitDiffPresentation.parse(Self.billingDiff)
        let fold = try XCTUnwrap(presentation.folds.first)
        XCTAssertEqual(fold.count, 3)
        _ = try await frame("git-diff-fold-\(fold.start)", in: window)
        try await click("git-diff-fold-\(fold.start)", in: window, until: {
            PresentationTestSupport.accessibilityFrames("git-diff-fold-\(fold.start)", in: window).isEmpty
                && !PresentationTestSupport.accessibilityFrames("git-diff-line-\(fold.start + 2)", in: window).isEmpty
        })
        try await read([["markPaid"]], in: window, named: "git-uncommitted-fold-open")
    }

    func testGapBetweenHunksFillsFromTheWorkingTree() async throws {
        let session = mockupSession()
        let window = try window(session, height: 1000)
        // New lines 6–8 lie between the first two hunks; opening the row reads the file through the tab's source.
        try await read([["3 unmodified lines"]], in: window, named: "git-uncommitted-gap")
        try await click("git-diff-gap-1", in: window, until: {
            !PresentationTestSupport.accessibilityFrames("git-diff-gap-line-6", in: window).isEmpty
        })
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("git-diff-gap-1", in: window).isEmpty)
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("git-diff-gap-line-8", in: window).isEmpty)
        // The fake tree's billing.ts is one export repeated: its lines fill the gap, numbered 5–7 on the old side.
        let gapLine = PresentationTestSupport.accessibilityLabels("git-diff-gap-line-6", in: window)
        XCTAssertTrue(gapLine.contains { $0.contains("5") && $0.contains("export const billing") }, "\(gapLine)")
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("git-diff-gap-2", in: window).isEmpty,
                       "the other gap stays closed")
        XCTAssertEqual(session.diffMode, .diff, "filling a gap stays in Diff")
    }

    func testSourceShowsTheWorkingTreeFile() async throws {
        let session = mockupSession()
        let window = try window(session)
        try await click("git-diff-mode-source", in: window, until: { session.diffMode == .source })
        // The fake tree's billing.ts: 150 lines of one export, numbered in a single gutter.
        try await TestSupport.eventually(diagnostic: "No source line 1") {
            !PresentationTestSupport.accessibilityFrames("git-diff-source-line-1", in: window).isEmpty
        }
        try await read([["export const billing = 1"]], in: window, named: "git-uncommitted-source")
    }

    func testBinaryAndTruncatedDiffs() async throws {
        let session = mockupSession()
        session.status?.changes.append(GitChange(path: "assets/logo.png", kind: .modified, area: .unstaged, binary: true,
                                                 oldSize: 48_000, newSize: 51_000))
        session.status?.truncated = true
        let window = try window(session, height: 1000)
        // The row says its sizes before it is picked, and the summary says the status was cut.
        try await TestSupport.eventually(diagnostic: "\(PresentationTestSupport.accessibilityLabels("git-overview-file-assets/logo.png", in: window))") {
            PresentationTestSupport.accessibilityLabels("git-overview-file-assets/logo.png", in: window)
                .contains { $0.contains("48 KB → 51 KB") }
        }
        try await read([["showing the first 5"]], in: window, named: "git-uncommitted-status-truncated")

        session.changesSelection = "unstaged:assets/logo.png"
        session.changesDiff = GitDiffState(key: "unstaged:assets/logo.png", diff: GitDiff(
            path: "assets/logo.png", text: "Binary files a/assets/logo.png and b/assets/logo.png differ\n", binary: true,
            oldSize: 48_000, newSize: 51_000))
        try await read([["binary · 48 KB → 51 KB", "binary • 48 KB → 51 KB", "48 KB → 51 KB", "48 KB - 51 KB"]],
                       in: window, named: "git-uncommitted-binary")

        session.changesSelection = billingID
        // Cut at a line end inside the second hunk, as the helper's bound cuts it.
        let cut = Self.billingDiff.components(separatedBy: "\n").prefix(14).joined(separator: "\n") + "\n"
        session.changesDiff = GitDiffState(key: billingID, diff: GitDiff(path: "src/routes/billing.ts", text: cut,
                                                                         truncated: true))
        try await read([["Output cut at the helper’s bound", "Output cut at the helper's bound", "Output cut at the helper"]],
                       in: window, named: "git-uncommitted-truncated")
    }
}
