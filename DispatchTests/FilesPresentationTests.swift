import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// The files view as the mockups draw it, hosted in a window and read back by
/// OCR: the header and its tabs, rows, the footer and each unavailable state.
@MainActor
final class FilesPresentationTests: RecordedCase {
    private let root = "/Users/ivan/src/api"
    /// The clock's now when the case starts (XCTest makes every case's instance before the run): the list measures its
    /// ages from the clock, so the mockup's tree is dated from it.
    private lazy var now = System.date()

    private func load(_ source: FakeFilesSource, _ session: FilesSession, _ path: String) async throws {
        let listing = try await source.list(path, hidden: true)
        session.listings[path] = FileListingState(listing: listing, loadedAt: now, error: nil, loading: false)
    }

    /// The F2a state: ~/src/api pinned, src, lib and routes open, billing.ts selected. `session` is the runtime's for a
    /// test that reaches it through the app's menus.
    private func mockupSession(_ given: FilesSession? = nil) async throws -> (FilesSession, FakeFilesSource) {
        let source = FakeFilesSource.mockupAPI(now: now)
        let session = given ?? FilesSession(id: System.uuid())
        session.home = source.home
        session.availability = .available(source)
        session.pinnedRoot = root
        session.showHidden = true
        for path in [root, root + "/src", root + "/src/lib", root + "/src/routes"] { try await load(source, session, path) }
        session.expanded = [root + "/src", root + "/src/lib", root + "/src/routes"]
        session.selection = [root + "/src/routes/billing.ts"]
        session.anchor = root + "/src/routes/billing.ts"
        return (session, source)
    }

    /// `inset`: the width of the pane's controls the header ends with, as `TerminalContentView` puts its mode switch there.
    private func window(_ session: FilesSession, width: CGFloat = 1180, height: CGFloat = 740,
                        inset: CGFloat = 0) -> NSWindow {
        AppFont.register()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: height), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: FilesView(session: session)
            .environment(\.filesHeaderAccessory, inset > 0 ? AnyView(Color.clear.frame(width: inset, height: 1)) : nil)
            .environment(\.appTypography, AppTypography())
            .preferredColorScheme(.dark))
        window.makeKeyAndOrderFront(nil)
        addTeardownBlock { @MainActor in try await AppReplay.retire {
            window.orderOut(nil)
            window.contentView = nil
        } }
        return window
    }

    /// A capture's color at `point` in the window's coordinates.
    private func color(at point: NSPoint, in snapshot: PresentationTestSupport.Snapshot, window: NSWindow) throws -> String {
        let root = try XCTUnwrap(window.contentView)
        let bitmap = snapshot.bitmap, scale = CGFloat(bitmap.pixelsWide) / root.bounds.width
        let local = root.convert(point, from: nil)
        let y = root.isFlipped ? local.y : root.bounds.height - local.y
        let color = try XCTUnwrap(bitmap.colorAt(x: Int(local.x * scale), y: Int(y * scale))?.usingColorSpace(.deviceRGB))
        return [color.redComponent, color.greenComponent, color.blueComponent].map { String(Int(($0 * 255).rounded())) }.joined(separator: ",")
    }

    /// Waits until OCR reads every text, then returns the snapshot that did.
    @discardableResult
    private func read(_ texts: [String], in window: NSWindow, named name: String,
                      file: StaticString = #filePath, line: UInt = #line) async throws -> PresentationTestSupport.Snapshot {
        var snapshot: PresentationTestSupport.Snapshot?
        try await TestSupport.eventually(timeout: .seconds(20), file: file, line: line,
                                         diagnostic: "OCR did not read \(texts): \((try? snapshot?.text()) ?? "")") {
            let capture = try await PresentationTestSupport.capture(window, named: name, in: "files-audit")
            snapshot = capture
            return try texts.allSatisfy { try capture.reads([$0]) }
        }
        return try XCTUnwrap(snapshot, file: file, line: line)
    }

    /// Waits until the element with `identifier` says `label`. Its accessibility label is the text as drawn: OCR reads
    /// the UI font's dotted zero as "•" and a trailing ellipsis as "..".
    private func says(_ label: String, _ identifier: String, in window: NSWindow,
                      file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(file: file, line: line, diagnostic:
            "\(identifier) said \(PresentationTestSupport.accessibilityLabels(identifier, in: window)), not \(label)") {
            PresentationTestSupport.accessibilityLabels(identifier, in: window).contains(label)
        }
    }

    /// The outline once SwiftUI has made the representable's views (the first layout, after the window shows).
    private func frame(_ identifier: String, in window: NSWindow, file: StaticString = #filePath,
                       line: UInt = #line) async throws -> NSRect {
        var found: NSRect?
        try await TestSupport.eventually(file: file, line: line, diagnostic: "No \(identifier) on screen") {
            found = PresentationTestSupport.accessibilityFrames(identifier, in: window).first
            return found != nil
        }
        return try XCTUnwrap(found, file: file, line: line)
    }

    private func outlineView(in window: NSWindow) async throws -> FilesOutlineView {
        let root = try XCTUnwrap(window.contentView)
        try await TestSupport.eventually(diagnostic: "No FilesOutlineView under the hosting view") {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: FilesOutlineView.self, in: root).first != nil
        }
        return try XCTUnwrap(PresentationTestSupport.views(of: FilesOutlineView.self, in: root).first)
    }

    func testListHeaderRowsAndFooter() async throws {
        let (session, _) = try await mockupSession()
        let window = window(session)
        let outline = try await outlineView(in: window)
        try await TestSupport.eventually { outline.numberOfRows == 17 }
        // .github, node_modules, src, lib, db.ts, stripe.ts, routes, billing.ts…
        XCTAssertEqual(outline.selectedRowIndexes, IndexSet(integer: 7))
        XCTAssertEqual(outline.level(forRow: 7), 2)
        // 24 points at the 12.5 design base, growing with the text.
        XCTAssertEqual(outline.rowHeight, FilesColumns.rowHeight(AppTypography()), accuracy: 0.5)
        // The default list (35% of 1,180 pt: 413 pt) leaves Size to the sort menu; the narrow-columns test covers it.
        try await read(["Files", "src", "api", "Name", "Modified"], in: window, named: "files-header")
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("files-search", in: window).isEmpty, "search shows as its glyph")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-hidden-toggle", in: window).isEmpty,
                      "no stray hidden-files button: the eye is files-show-hidden")
        // With Size hidden the outline fits the clip: AppKit kept its old width, which put Modified past the edge.
        let clip = try XCTUnwrap(outline.enclosingScrollView?.contentSize.width)
        XCTAssertEqual(outline.frame.width, clip, accuracy: 0.5)
        let modified = try XCTUnwrap(outline.tableColumns.firstIndex { $0.identifier.rawValue == "modified" })
        XCTAssertLessThanOrEqual(outline.rect(ofColumn: modified).maxX, clip + 0.5, "Modified inside the list")
        try await read(["billing.ts", "health.ts", "pnpm-lock.yaml", "35m"], in: window, named: "files-rows")
        // Sizes hold zeros, which OCR misreads in the UI font: the size column's cell says what it draws. The default
        // list hides Size; a narrower preview brings it back.
        session.previewWidth = 560
        try await TestSupport.eventually(diagnostic: "Size did not show at a 620 pt list") {
            outline.tableColumns.first { $0.identifier.rawValue == "size" }?.isHidden == false
        }
        let lock = try XCTUnwrap((0..<outline.numberOfRows).first {
            (outline.view(atColumn: 0, row: $0, makeIfNecessary: true) as? NSTableCellView)?.textField?.stringValue == "pnpm-lock.yaml"
        })
        XCTAssertEqual((outline.view(atColumn: 2, row: lock, makeIfNecessary: true) as? NSTableCellView)?.textField?.stringValue,
                       "190 KB")
        try await read(["items", "selected"], in: window, named: "files-footer")
        try await says("10 items · 1 selected", "files-footer-summary", in: window)

        // A refresh with the same entries changing no row is FilesListTests' (the controller without a window).
        session.filter = "bill"
        try await TestSupport.eventually { outline.numberOfRows == 3 }
        XCTAssertEqual(outline.selectedRowIndexes, IndexSet(integer: 2), "the selection follows its path through the filter")
    }

    /// With Liquid Glass the bar is the app's other glass chrome, the pane toggle on a glass pill; the same places as flat:
    /// the tab's name, where you are, the toggle last. A list's own tools are with it: Files' eye and search in its column
    /// header, before the sorts; Commits' search in its footer.
    func testHeaderIsGlassOnEveryTab() async throws {
        try XCTSkipUnless(LiquidGlassStore.supported, "Liquid Glass needs macOS 26")
        let original = LiquidGlassStore.shared.enabled
        LiquidGlassStore.shared.enabled = true
        defer { AppReplay.retire { LiquidGlassStore.shared.enabled = original } }
        let (session, _) = try await mockupSession()
        repository(session)
        let window = window(session)
        _ = try await outlineView(in: window)
        for tab in FilesTab.allCases {
            session.tab = tab
            try await TestSupport.eventually(diagnostic: "the glass header did not settle on \(tab)") {
                let title = PresentationTestSupport.accessibilityFrames("files-tab-title", in: window).first
                let place = PresentationTestSupport.accessibilityFrames(tab == .files ? "files-crumbs" : "files-location",
                                                                        in: window).first
                let search = PresentationTestSupport.accessibilityFrames("files-search", in: window).first
                let pane = PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first
                guard let title, let place, let search, let pane else { return false }
                // The Files list's hidden-files eye comes before its search; Commits has none.
                let eye = PresentationTestSupport.accessibilityFrames("files-show-hidden", in: window).first
                guard tab == .files ? eye.map({ $0.maxX <= search.minX + 0.5 && abs($0.midY - search.midY) < 1 }) == true : eye == nil
                else { return false }
                return title.maxX < place.minX && place.maxX < pane.minX && search.maxY <= title.minY && search.maxX <= 414
                    && pane.maxX <= 1_180 - 12 + 0.5
            }
            _ = try await PresentationTestSupport.capture(window, named: "files-header-glass-\(tab)", in: "files-audit")
        }
    }

    /// The link button: lit while the view follows the shell; a click stays in the folder shown, another follows again.
    func testFollowShellButtonPinsAndFollowsAgain() async throws {
        let (session, _) = try await mockupSession()
        session.pinnedRoot = nil
        let window = window(session)
        _ = try await outlineView(in: window)
        func click() async throws {
            let button = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-follow-shell", in: window).first)
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: button.midX, y: button.midY))
        }
        try await click()
        try await TestSupport.eventually(diagnostic: "the click did not pin the folder") { !session.followsShell }
        try await click()
        try await TestSupport.eventually(diagnostic: "the click did not follow the shell again") { session.followsShell }
    }

    /// The search glyph opens the field with the keyboard in it; esc clears and folds it back to the glyph.
    func testSearchOpensFromItsGlyphAndFoldsBackWhenCleared() async throws {
        let (session, _) = try await mockupSession()
        let window = window(session)
        _ = try await outlineView(in: window)
        let glyph = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-search", in: window).first)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-filter", in: window).isEmpty)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: glyph.midX, y: glyph.midY))
        try await TestSupport.eventually(diagnostic: "the field did not open with the keyboard") {
            !PresentationTestSupport.accessibilityFrames("files-filter", in: window).isEmpty
                && window.firstResponder is NSTextView
        }
        try await read(["Filter"], in: window, named: "files-search-open")
        session.filter = "bill"
        session.focusRequest = System.uuid()
        try await TestSupport.eventually(diagnostic: "a search with text stays open") {
            !(window.firstResponder is NSTextView) && !PresentationTestSupport.accessibilityFrames("files-filter", in: window).isEmpty
        }
        session.filter = ""
        try await TestSupport.eventually(diagnostic: "an empty search without the keyboard folds back") {
            PresentationTestSupport.accessibilityFrames("files-filter", in: window).isEmpty
                && !PresentationTestSupport.accessibilityFrames("files-search", in: window).isEmpty
        }
    }

    /// F2a's repository: four changed files (one staged and changed again, an ignored folder that counts for nothing).
    private func repository(_ session: FilesSession) {
        func change(_ path: String, _ kind: GitChangeKind, _ area: GitChangeArea) -> GitChange {
            GitChange(path: path, kind: kind, area: area)
        }
        session.git = .repository(GitRepository(root: root))
        session.status = GitStatus(branch: "main", head: "4f1c2e9", upstream: "origin/main", changes: [
            change("src/routes/chat.ts", .modified, .staged), change("src/routes/billing.ts", .modified, .staged),
            change("src/routes/billing.ts", .modified, .unstaged), change("src/lib/db.ts", .modified, .unstaged),
            change("tests/idempotency.test.ts", .untracked, .untracked), change("node_modules", .ignored, .untracked),
        ], loadedAt: now)
    }

    func testHeaderNamesTheTabInsideAndOutsideARepository() async throws {
        let (session, _) = try await mockupSession()
        repository(session)
        let window = window(session)
        // The tab's name, then where you are; the Files tab's own line shows nothing of git, the branch included. The
        // files tabs are the strip's mode button's (its menu), not the header's.
        try await read(["Files", "src"], in: window, named: "files-header-repository")
        try await says("Files", "files-tab-title", in: window)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-segment-commits", in: window).isEmpty)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-branch", in: window).isEmpty)
        try await says("10 items · 1 selected", "files-footer-summary", in: window)
        let title = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-tab-title", in: window).first)
        let crumbs = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-crumbs", in: window).first)
        XCTAssertLessThan(title.maxX, crumbs.minX, "the name leads the line")
        // The link follows the folder it belongs to: right after the crumbs, apart from the trailing controls.
        let follow = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-follow-shell", in: window).first)
        let search = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-search", in: window).first)
        XCTAssertLessThan(crumbs.maxX, follow.minX)
        XCTAssertLessThan(follow.maxX, crumbs.maxX + 40, "the link sits beside the path")
        XCTAssertLessThanOrEqual(search.maxY, follow.minY, "the search is the list's, under the header")
        // The same place on every tab: the name first, the toggle at the trailing end, the search with the list under them.
        for (tab, name) in [(FilesTab.files, "Files"), (.commits, "Commits")] {
            session.tab = tab
            try await says(name, "files-tab-title", in: window)
            try await TestSupport.eventually(diagnostic: "the header did not settle on \(tab)") {
                let search = PresentationTestSupport.accessibilityFrames("files-search", in: window).first
                let pane = PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first
                let title = PresentationTestSupport.accessibilityFrames("files-tab-title", in: window).first
                guard let search, let pane, let title else { return false }
                return title.maxX < pane.minX && search.maxY <= title.minY && pane.maxX <= 1_180 - 12 + 0.5
            }
        }
        session.tab = .files

        // git missing on the host: the Files tab says nothing of it.
        session.git = .unavailable("git is not installed on homelab")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-footer-git", in: window).isEmpty)
        session.git = .repository(GitRepository(root: root))

        // Outside a repository (the shell cd'd out of it): Files, and nothing of git.
        session.git = .none
        try await says("Files", "files-tab-title", in: window)
        let snapshot = try await read(["Files", "items"], in: window, named: "files-header-none")
        XCTAssertFalse(try snapshot.reads(["main"]), "nothing of git outside a repository")
        XCTAssertFalse(try snapshot.reads(["not a repository"]), "the Files tab says nothing of git")
    }

    /// Narrow and short, the preview has no room beside or under the list: opening a file (⏎, a double click) shows it
    /// in the list's place, the header's name turned into a button back to the list, as ⌥⌘P does (no pane toggle
    /// shows there); the narrow list gives up Size, then Modified.
    func testANarrowViewShowsTheOpenedFileInTheListsPlace() async throws {
        let (session, _) = try await mockupSession()
        let window = window(session, width: 360, height: 480)
        let outline = try await outlineView(in: window)
        try await TestSupport.eventually { session.splitNarrow }
        func columns() -> [String] { outline.tableColumns.filter { !$0.isHidden }.map(\.title) }
        // Size goes first (FilesListTests has the widths; a scroller here takes some of them).
        try await TestSupport.eventually(diagnostic: "columns \(columns())") { !columns().contains("Size") }
        window.setContentSize(NSSize(width: 300, height: 480))
        try await TestSupport.eventually(diagnostic: "columns \(columns())") { columns() == ["Name"] }
        window.setContentSize(NSSize(width: 360, height: 480))

        let path = root + "/src/routes/billing.ts"
        let entry = try XCTUnwrap(session.listings[root + "/src/routes"]?.entries.first { $0.name == "billing.ts" })
        session.open(FilesRow(id: path, parent: root + "/src/routes", depth: 2, kind: .entry, entry: entry, title: entry.name,
                              modified: "", size: ""))
        XCTAssertTrue(session.narrowDetail)
        let back = try await frame("files-split-back", in: window)
        let header = try await frame("file-preview-header", in: window)
        let preview = try await frame("file-preview", in: window)
        // One row: the preview's header leads with the way back; the files header (its search and the pane's toggle)
        // gives way to it.
        XCTAssertTrue(header.contains(NSPoint(x: back.midX, y: back.midY)), "the way back leads the preview's header")
        XCTAssertLessThan(back.minX, 20)
        // The header's accessibility frame is its contents' (inside the row's padding), not the row: no room for
        // another row above it.
        XCTAssertLessThan(preview.maxY - header.maxY, header.height, "the header is the pane's top row")
        XCTAssertLessThan(preview.minX, 2, "the preview takes the list's place")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-header", in: window).isEmpty, "no second row")
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-search", in: window).isEmpty)
        // 480 pt tall fits both, so the bar keeps the views toggle, where the files header has it (checked below).
        let drilledToggle = try await frame("files-views-toggle", in: window)
        try await says("billing.ts", "file-preview-name", in: window)
        let name = try await frame("file-preview-name", in: window)
        let drilled = try await PresentationTestSupport.capture(window, named: "files-one-column-preview", in: "files-audit")
        // `ViewThatFits` keeps the folder's element when it does not draw it: the capture says whether it shows.
        let location = try drilled.text().contains("routes")
            ? PresentationTestSupport.accessibilityFrames("file-preview-location", in: window).first : nil
        // The test VM's desktop sometimes drops a synthesized click; another is harmless.
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "the way back did not take the click") {
            if !session.narrowDetail { return true }
            try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: back.midX, y: back.midY))
            return !session.narrowDetail
        }
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("file-preview", in: window).isEmpty }
        try await says("Files", "files-tab-title", in: window)
        // The bar inside a file is the files header's: its color and its height.
        let listed = try await PresentationTestSupport.capture(window, named: "files-one-column-list", in: "files-audit")
        let barPoint = NSPoint(x: 355, y: 480 - 4)
        XCTAssertEqual(try color(at: barPoint, in: drilled, window: window), try color(at: barPoint, in: listed, window: window),
                       "the bar's color inside a file and on the list")
        let bar = try await frame("files-header", in: window)
        XCTAssertEqual(header.height, bar.height, accuracy: 6, "the bar's height inside a file and on the list")
        // The mode's label is as wide drilled or not: the crumbs start where the bar's first word did (the file's
        // folder while it has room, else its name).
        let crumbs = try await frame("files-crumbs", in: window)
        XCTAssertEqual(crumbs.minX, (location ?? name).minX, accuracy: 1, "what follows the tab's name starts at one place")
        // 480 pt tall has room for both: the Single view toggle shows (lit) and stacks the preview under the list.
        try await says("Show list and preview", "files-views-toggle", in: window)
        let views = try await frame("files-views-toggle", in: window)
        XCTAssertEqual(views.midX, drilledToggle.midX, accuracy: 1, "the toggle stands where it stood inside the file")
        XCTAssertEqual(views.midY, drilledToggle.midY, accuracy: 1)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: views.midX, y: views.midY))
        try await TestSupport.eventually { session.oneView == false && !session.splitNarrow }
        try await says("Show one view", "files-views-toggle", in: window)
        _ = try await frame("file-preview", in: window)
        _ = try await PresentationTestSupport.capture(window, named: "files-one-column-both", in: "files-audit")
    }

    /// One column inside a file, where the list and its path are out of sight: the bar names the file's folder before
    /// its name while there is room, and drops it first when there is not.
    func testOneColumnFileBarNamesItsFolderWhileThereIsRoom() async throws {
        let (session, _) = try await mockupSession()
        let window = window(session, width: 700, height: 480)
        _ = try await outlineView(in: window)
        try await TestSupport.eventually { session.splitNarrow }
        let path = root + "/src/routes/billing.ts"
        let entry = try XCTUnwrap(session.listings[root + "/src/routes"]?.entries.first { $0.name == "billing.ts" })
        session.open(FilesRow(id: path, parent: root + "/src/routes", depth: 2, kind: .entry, entry: entry, title: entry.name,
                              modified: "", size: ""))
        try await says("src/routes /", "file-preview-location", in: window)
        let location = try await frame("file-preview-location", in: window)
        let name = try await frame("file-preview-name", in: window)
        XCTAssertLessThan(location.maxX, name.minX, "the folder leads the name")
        _ = try await PresentationTestSupport.capture(window, named: "files-one-column-location", in: "files-audit")
        window.setContentSize(NSSize(width: 300, height: 480))
        // Drawn or not, `ViewThatFits` keeps the unchosen folder's element: what shows is read off the capture.
        try await TestSupport.eventually(timeout: .seconds(10), diagnostic: "the folder stayed at 300 pt") {
            window.contentView?.layoutSubtreeIfNeeded()
            let text = try await PresentationTestSupport.capture(window, named: "files-one-column-location-300", in: "files-audit").text()
            // The name may be cut in its middle ("bil…ts") with the toggle in the bar: only the folder must go.
            return text.contains("bil") && !text.contains("routes")
        }
        try await says("billing.ts", "file-preview-name", in: window)
    }

    /// Narrow and tall (half a laptop's window), the preview goes under the list at the view's width.
    func testANarrowTallViewStacksThePreviewUnderTheList() async throws {
        let (session, _) = try await mockupSession()
        let window = window(session, width: 602, height: 840)
        let outline = try await outlineView(in: window)
        try await TestSupport.eventually { !session.splitNarrow }
        let preview = try await frame("file-preview", in: window)
        let list = outline.enclosingScrollView.map { $0.convert($0.bounds, to: nil) } ?? .zero
        XCTAssertLessThanOrEqual(preview.maxY, list.minY + 1, "the preview sits under the list")
        XCTAssertLessThan(preview.minX, 2)
        XCTAssertGreaterThan(preview.width, 600, "at the view's width")
        XCTAssertNil(divider(in: window), "no divider to drag between rows")
        _ = try await PresentationTestSupport.capture(window, named: "files-stacked", in: "files-audit")
    }

    func testNarrowHeaderKeepsItsControlsInside() async throws {
        let (session, _) = try await mockupSession()
        repository(session)
        let inset: CGFloat = 70
        let window = window(session, width: 1180, inset: inset)
        try await says("Files", "files-tab-title", in: window)
        for width: CGFloat in [600, 480] {
            window.setContentSize(NSSize(width: width, height: 740))
            try await TestSupport.eventually(diagnostic: "the header did not settle at \(width) pt") {
                window.contentView?.layoutSubtreeIfNeeded()
                let toggle = PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first
                return toggle.map { $0.maxX <= width - 12 - inset + 0.5 } ?? false
            }
            // The crumbs fold, then clip to nothing (their element keeps its laid-out frame); the name and the link
            // after the crumbs never clip.
            let title = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-tab-title", in: window).first)
            let follow = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-follow-shell", in: window).first)
            XCTAssertGreaterThanOrEqual(title.minX, 11.5, "nothing spills past the leading edge at \(width) pt")
            XCTAssertLessThan(title.maxX, follow.minX, "at \(width) pt")
        }
        _ = try await PresentationTestSupport.capture(window, named: "files-header-repository-narrow", in: "files-audit")
    }

    /// A split's unfocused Files pane: a mouse-down anywhere over it focuses the pane though the view under it (here
    /// one that takes the click, as Files' outline and Git's commits do) never passes the click on, and the click still
    /// lands there. Clicks outside the pane, or once it is focused, focus nothing.
    func testAClickInAnUnfocusedFilesPaneFocusesIt() async throws {
        try DesktopTestSupport.requireUnlocked()
        final class Taker: NSView {
            var clicks = 0
            override func mouseDown(with event: NSEvent) { clicks += 1 }
            // As Files' outline does (FilesView): a click lands while the app is not active too, as in the test VMs.
            override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 400, height: 300), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let container = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        let pane = PaneClickFocusView(frame: NSRect(x: 0, y: 0, width: 200, height: 300))
        let taker = Taker(frame: pane.frame)
        container.addSubview(pane); container.addSubview(taker)
        window.contentView = container
        defer { pane.active = false; window.orderOut(nil); window.contentView = nil; window.close() }
        var focused = 0
        pane.focus = { focused += 1 }
        pane.active = true
        try await TestSupport.eventually(diagnostic: "the test window did not become key") {
            NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
            return NSApp.keyWindow === window
        }
        // Through the app's queue, as a real click comes: local monitors see it there, not in window.sendEvent.
        func click(_ point: NSPoint) throws {
            NSApp.postEvent(try PresentationTestSupport.mouseEvent(.leftMouseDown, in: window, at: point), atStart: false)
            NSApp.postEvent(try PresentationTestSupport.mouseEvent(.leftMouseUp, in: window, at: point), atStart: false)
        }
        try click(NSPoint(x: 300, y: 150))
        try click(NSPoint(x: 100, y: 150))
        try await TestSupport.eventually(diagnostic: "clicks \(taker.clicks), focused \(focused), active \(NSApp.isActive), key \(NSApp.keyWindow === window)") { taker.clicks == 1 }
        XCTAssertEqual(focused, 1, "the click over the pane focused it, the one beside it did not")
        pane.active = false
        try click(NSPoint(x: 100, y: 150))
        try await TestSupport.eventually(diagnostic: "clicks \(taker.clicks)") { taker.clicks == 2 }
        XCTAssertEqual(focused, 1, "a focused pane's clicks focus nothing")
    }

    func testControlCommandDigitsAndShiftCommandLettersSwitchTheTabs() async throws {
        try DesktopTestSupport.requireUnlocked()
        let runtime = TerminalRuntime.shared, previous = runtime.workspace
        let controller = AppDelegate(), workspace = controller.workspace
        let tab = TerminalTab(directory: root)
        workspace.spaces = [Space(name: "api", tab: tab)]
        workspace.selectedSpace = workspace.spaces.first?.id
        runtime.workspace = workspace
        let menus = (NSApp.mainMenu, NSApp.windowsMenu, NSApp.helpMenu)
        defer { AppReplay.retire {
            runtime.files.forget(tab.id); runtime.chat.close(tab.id); runtime.workspace = previous
            NSApp.mainMenu = menus.0; NSApp.windowsMenu = menus.1; NSApp.helpMenu = menus.2
        } }
        // The runtime's session, as the menus reach it. Its loader idles: no TerminalContentView presents it.
        let (session, _) = try await mockupSession(runtime.files.session(for: tab.id))
        repository(session)
        runtime.files.switchMode(tab.id, to: .files)
        let window = window(session)
        controller.window = window
        controller.buildMenus()
        try await TestSupport.eventually(diagnostic: "the test window did not become key") {
            NSRunningApplication.current.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
            NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
            return NSApp.keyWindow === window
        }
        _ = try await outlineView(in: window)
        func press(_ code: UInt16, _ key: String, _ modifiers: NSEvent.ModifierFlags) -> Bool {
            NSApp.mainMenu?.performKeyEquivalent(with: TerminalTestSupport.keyEvent(code, key, in: window, modifiers: modifiers)) == true
        }
        func outlineShows() -> Bool {
            window.contentView.map { !PresentationTestSupport.views(of: FilesOutlineView.self, in: $0).isEmpty } ?? false
        }

        // ⌃⌘4: Commits, the list and its footer gone with the Files tab.
        XCTAssertTrue(press(21, "4", [.control, .command]))
        XCTAssertEqual(session.tab, .commits)
        try await TestSupport.eventually(diagnostic: "the Files tab's list stayed") {
            !outlineShows() && PresentationTestSupport.accessibilityFrames("files-footer", in: window).isEmpty
        }
        // Where you are on Commits: the repository and its branch, no host, no path.
        try await says("api · main · up to date with origin/main", "files-location", in: window)
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-follow-shell", in: window).isEmpty,
                      "following the shell is the Files tab's")
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("files-search", in: window).isEmpty,
                       "Commits has a search of its own")
        _ = try await PresentationTestSupport.capture(window, named: "files-tab-commits", in: "files-audit")
        // ⌃⌘5 is no mode any more; ⌃⌘3: Files again, the list back.
        XCTAssertFalse(press(23, "5", [.control, .command]))
        XCTAssertEqual(session.tab, .commits)
        XCTAssertTrue(press(20, "3", [.control, .command]))
        XCTAssertEqual(session.tab, .files)
        try await TestSupport.eventually(diagnostic: "the list did not come back") { outlineShows() }
        XCTAssertTrue(PresentationTestSupport.accessibilityFrames("files-branch", in: window).isEmpty, "no git on Files")

        // ⌃⌘1: the terminal; ⌃⌘4 from there opens files on Commits, as ⇧⌘L does.
        XCTAssertTrue(press(18, "1", [.control, .command]))
        XCTAssertEqual(runtime.files.mode(for: tab.id), .terminal)
        XCTAssertTrue(press(21, "4", [.control, .command]))
        XCTAssertEqual(runtime.files.mode(for: tab.id), .files)
        XCTAssertEqual(session.tab, .commits)

        // ⇧⌘L opens files on Commits from the terminal; ⇧⌘U is nothing any more.
        runtime.files.switchMode(tab.id, to: .terminal)
        XCTAssertFalse(press(32, "U", [.command, .shift]))
        XCTAssertEqual(runtime.files.mode(for: tab.id), .terminal)
        XCTAssertTrue(press(37, "L", [.command, .shift]))
        XCTAssertEqual(runtime.files.mode(for: tab.id), .files)
        XCTAssertEqual(session.tab, .commits)

        // The shell left the repository: back on Files, and the git keys do nothing.
        session.git = .none
        XCTAssertEqual(session.tab, .files)
        _ = press(21, "4", [.control, .command]); _ = press(37, "L", [.command, .shift])
        XCTAssertEqual(session.tab, .files)
        try await TestSupport.eventually(diagnostic: "the list did not come back") { outlineShows() }
    }

    func testEmptyFolderAndLoading() async throws {
        let (session, source) = try await mockupSession()
        source.directory(root + "/empty")
        try await load(source, session, root + "/empty")
        session.pinnedRoot = root + "/empty"
        let window = window(session)
        // With hidden items left out the line says how to show them; with them shown, the folder is empty.
        let empty = FilesFormatting.empty(hidden: session.showsHidden(default: FilesView.hiddenSetting))
        try await read([String(empty.prefix { $0 != "·" }).trimmingCharacters(in: .whitespaces)], in: window, named: "files-empty")
        try await says("0 items", "files-footer-summary", in: window)
        session.availability = .loading
        try await read(["Loading"], in: window, named: "files-loading")
    }

    func testUnavailableStates() async throws {
        let (session, _) = try await mockupSession()
        session.hostLabel = "homelab"
        session.availability = .plainSSH(host: "homelab")
        let window = window(session)
        // OCR reads a trailing ellipsis as ".." or drops it: the buttons' labels say the exact words.
        try await read(["Files need dispatch-helper on homelab", "plain SSH", "Install helper", "Not now"],
                       in: window, named: "files-plain-ssh")
        try await says("Install helper…", "files-install-helper", in: window)
        session.availability = .notGranted(host: "homelab", scope: nil)
        try await read(["Files are off for homelab", "Change integration"], in: window, named: "files-not-granted")
        try await says("Change integration…", "files-change-integration", in: window)
        session.availability = .unavailable(message: "The helper on homelab stopped")
        try await read(["Files are unavailable", "The helper on homelab stopped"], in: window, named: "files-unavailable")
        session.availability = .offline(host: "homelab", since: System.date().addingTimeInterval(-125))
        try await read(["homelab offline", "list is 2 min old", "Reconnect", "billing.ts"], in: window, named: "files-offline")
    }

    // MARK: Divider and hidden preview

    private func mouse(_ type: NSEvent.EventType, at point: NSPoint, in window: NSWindow, clicks: Int = 1,
                       file: StaticString = #filePath, line: UInt = #line) throws -> NSEvent {
        try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: clicks, pressure: type == .leftMouseUp ? 0 : 1), file: file, line: line)
    }

    /// The divider's strip once laid out, and the centre of its 1 pt line in window coordinates.
    private func divider(in window: NSWindow) -> (view: FilesPreviewDividerView, x: CGFloat)? {
        guard let root = window.contentView else { return nil }
        root.layoutSubtreeIfNeeded()
        return PresentationTestSupport.views(of: FilesPreviewDividerView.self, in: root).first.map {
            ($0, $0.convert($0.bounds, to: nil).midX)
        }
    }

    private func dividerSits(at x: CGFloat, in window: NSWindow, file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(file: file, line: line, diagnostic:
            "The divider sits at \(divider(in: window).map { "\($0.x)" } ?? "nothing"), not \(x)") {
            guard let found = divider(in: window) else { return false }
            return abs(found.x - x) < 0.5
        }
    }

    /// The outline column's width, which spans from the view's leading edge to the divider.
    private func listWidth(_ outline: FilesOutlineView) -> CGFloat {
        outline.enclosingScrollView.map { $0.convert($0.bounds, to: nil).width } ?? 0
    }

    func testPreviewDividerFollowsTheWidthAndADrag() async throws {
        let (session, _) = try await mockupSession()
        let files = TerminalRuntime.shared.files
        let remembered = files.lastPreviewWidth
        addTeardownBlock { @MainActor in try await AppReplay.retire { files.lastPreviewWidth = remembered } }
        let window = window(session)
        let outline = try await outlineView(in: window)
        // 1,180 pt: the default 413 pt list (35%), the preview the rest, its line at the list's trailing edge.
        try await dividerSits(at: 413.5, in: window)
        XCTAssertEqual(listWidth(outline), 413, accuracy: 1)
        let strip = try XCTUnwrap(divider(in: window)).view
        XCTAssertEqual(strip.bounds.width, FilesPreviewDividerView.hitWidth)
        // Counted once the window has settled (its first frames and key status update the outline).
        try await read(["billing.ts", "Modified"], in: window, named: "files-divider-default")
        let controller = try XCTUnwrap(outline.delegate as? FilesOutlineController)
        let updates = controller.updates

        // A width set from outside moves the line.
        session.previewWidth = 400
        try await dividerSits(at: 780.5, in: window)
        XCTAssertEqual(listWidth(outline), 780, accuracy: 1)
        session.previewWidth = 410
        try await dividerSits(at: 770.5, in: window)
        session.previewWidth = 400
        try await dividerSits(at: 780.5, in: window)

        // A drag from the line: the strip takes the click over the list's and the preview's views, and the line
        // follows the pointer. The chosen width carries to new tabs.
        let y = window.contentLayoutRect.midY
        let start = NSPoint(x: 780.5, y: y)
        XCTAssertTrue(window.contentView?.hitTest(window.contentView!.convert(start, from: nil)) === strip,
                      "the divider's strip is on top where it overlaps the columns")
        XCTAssertTrue(window.contentView?.hitTest(window.contentView!.convert(NSPoint(x: 777.5, y: y), from: nil)) === strip,
                      "the strip reaches past the line into the list")
        window.sendEvent(try mouse(.leftMouseDown, at: start, in: window))
        window.sendEvent(try mouse(.leftMouseDragged, at: NSPoint(x: 730.5, y: y), in: window))
        try await dividerSits(at: 730.5, in: window)
        window.sendEvent(try mouse(.leftMouseDragged, at: NSPoint(x: 680.5, y: y), in: window))
        window.sendEvent(try mouse(.leftMouseUp, at: NSPoint(x: 680.5, y: y), in: window))
        XCTAssertEqual(session.previewWidth, 500)
        XCTAssertEqual(files.lastPreviewWidth, 500)
        try await dividerSits(at: 680.5, in: window)
        XCTAssertEqual(listWidth(outline), 680, accuracy: 1)
        XCTAssertEqual(controller.updates, updates, "moving the divider resizes the outline without updating it")
        try await read(["billing.ts", "Modified"], in: window, named: "files-divider-dragged")

        // Dragged past either minimum it stops: the preview keeps 240 pt, the list 320 pt.
        window.sendEvent(try mouse(.leftMouseDown, at: NSPoint(x: 680.5, y: y), in: window))
        window.sendEvent(try mouse(.leftMouseDragged, at: NSPoint(x: 1_170, y: y), in: window))
        window.sendEvent(try mouse(.leftMouseUp, at: NSPoint(x: 1_170, y: y), in: window))
        XCTAssertEqual(session.previewWidth, 240)
        try await dividerSits(at: 940.5, in: window)
        let narrow = try XCTUnwrap(divider(in: window)).x
        window.sendEvent(try mouse(.leftMouseDown, at: NSPoint(x: narrow, y: y), in: window))
        window.sendEvent(try mouse(.leftMouseDragged, at: NSPoint(x: 20, y: y), in: window))
        window.sendEvent(try mouse(.leftMouseUp, at: NSPoint(x: 20, y: y), in: window))
        XCTAssertEqual(session.previewWidth, 860)
        try await dividerSits(at: 320.5, in: window)

        // A click that does not move leaves the width alone; a double-click puts the default back.
        session.previewWidth = 500
        try await dividerSits(at: 680.5, in: window)
        let line = NSPoint(x: 680.5, y: y)
        window.sendEvent(try mouse(.leftMouseDown, at: line, in: window))
        window.sendEvent(try mouse(.leftMouseUp, at: line, in: window))
        XCTAssertEqual(session.previewWidth, 500)
        window.sendEvent(try mouse(.leftMouseDown, at: line, in: window, clicks: 2))
        window.sendEvent(try mouse(.leftMouseUp, at: line, in: window, clicks: 2))
        XCTAssertNil(session.previewWidth)
        XCTAssertNil(files.lastPreviewWidth)
        try await dividerSits(at: 413.5, in: window)
    }

    /// One view in a wide window: the list spans the view, the preview is not mounted and a selection loads nothing
    /// until both show again.
    func testOneViewLeavesTheListTheViewAndLoadsNothing() async throws {
        let (session, source) = try await mockupSession()
        let billing = root + "/src/routes/billing.ts", health = root + "/src/routes/health.ts"
        session.showPreview(billing, entry: nil)
        let window = window(session)
        let outline = try await outlineView(in: window)
        try await dividerSits(at: 413.5, in: window)
        try await says("Show one view", "files-views-toggle", in: window)
        try await TestSupport.eventually { source.calls.contains("read \(billing)") }
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("file-preview", in: window).isEmpty)

        // The header's views button: one view, on the file being previewed, in the list's place.
        let toggle = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: toggle.midX, y: toggle.midY))
        try await TestSupport.eventually { session.oneView == true }
        try await TestSupport.eventually(diagnostic: "the previewed file did not take the list's place") {
            session.narrowDetail && self.divider(in: window) == nil
                && !PresentationTestSupport.accessibilityFrames("file-preview", in: window).isEmpty
        }
        // The file's bar takes the header's place, and the toggle stays where it was.
        let kept = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first,
                                 "the views toggle left with the files header")
        XCTAssertEqual(kept.midX, toggle.midX, accuracy: 1)
        XCTAssertEqual(kept.midY, toggle.midY, accuracy: 1)
        // Back, as esc: the list spans the view, with no divider and no preview.
        session.goBack()
        try await says("Show list and preview", "files-views-toggle", in: window)
        try await TestSupport.eventually(diagnostic: "the divider or the preview is still mounted") {
            self.divider(in: window) == nil && PresentationTestSupport.accessibilityFrames("file-preview", in: window).isEmpty
        }
        XCTAssertEqual(listWidth(outline), 1_180, accuracy: 1)
        // The header keeps the toggle inside the view, the search in the list under it.
        let shown = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first)
        let search = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-search", in: window).first)
        XCTAssertLessThanOrEqual(search.maxY, shown.minY)
        XCTAssertLessThanOrEqual(shown.maxX, 1_180 - 12 + 0.5)

        // A selection on one view sets the preview and reads nothing until both show.
        let rows = session.rows(root: root, settingHidden: true)
        let row = try XCTUnwrap(rows.first { $0.id == health })
        session.selectionChanged(to: [row], anchor: row)
        XCTAssertEqual(session.preview?.path, health)
        try await read(["billing.ts", "health.ts", "Size"], in: window, named: "files-preview-hidden")
        XCTAssertFalse(source.calls.contains("read \(health)"), "one view loads no preview: \(source.calls)")

        let again = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: again.midX, y: again.midY))
        try await TestSupport.eventually { session.oneView == false }
        try await says("Show one view", "files-views-toggle", in: window)
        try await dividerSits(at: 413.5, in: window)
        try await TestSupport.eventually { source.calls.contains("read \(health)") }
        try await read(["health", "ok"], in: window, named: "files-preview-shown-again")
    }

    /// A narrow list hides Size, then Modified; their sorts stay in a menu at the header's end, which names the hidden
    /// column while the list is sorted by it. Wide enough for every column, the menu goes.
    func testNarrowColumnHeaderKeepsEverySortInAMenu() async throws {
        AppFont.register()
        let session = FilesSession(id: System.uuid())
        let narrow = FilesColumns.shown(width: 200, typography: AppTypography())
        XCTAssertFalse(narrow.modified || narrow.size, "200 pt hides both")
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 200, height: 60), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close(); window.contentView = nil }
        window.contentView = NSHostingView(rootView: FilesColumnHeader(session: session))
        window.makeKeyAndOrderFront(nil)
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("files-sort-menu", in: window).isEmpty }
        session.chooseSort(.modified)
        try await read(["Name", "Modified"], in: window, named: "files-columns-narrow-sorted")
        window.setContentSize(NSSize(width: 900, height: 60))
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("files-sort-menu", in: window).isEmpty }
        try await read(["Name", "Modified", "Size"], in: window, named: "files-columns-wide")
    }

    func testNarrowHeaderKeepsThePreviewToggleClearOfTheSwitch() async throws {
        let (session, _) = try await mockupSession()
        // 900 pt is the narrowest view with a preview beside the list; the switch's room is about what a floating
        // switch takes.
        let inset: CGFloat = 70
        let window = window(session, width: 900, inset: inset)
        try await dividerSits(at: 320.5, in: window)
        try await says("Show one view", "files-views-toggle", in: window)
        let toggle = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first)
        let follow = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-follow-shell", in: window).first)
        let search = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-search", in: window).first)
        XCTAssertLessThan(follow.maxX, toggle.minX)
        XCTAssertLessThanOrEqual(search.maxY, toggle.minY)
        XCTAssertLessThanOrEqual(search.maxX, 320.5, "inside the list")
        XCTAssertLessThanOrEqual(toggle.maxX, 900 - 12 - inset + 0.5, "the toggle stays out of the switch's room")
        try await read(["Files", "Name"], in: window, named: "files-header-narrow")
        // Narrower the preview goes under the list, and the crumbs give the toggle its room.
        for width: CGFloat in [560, 480] {
            window.setContentSize(NSSize(width: width, height: 740))
            try await TestSupport.eventually { self.divider(in: window) == nil }
            let toggle = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-views-toggle", in: window).first)
            let search = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("files-search", in: window).first)
            XCTAssertLessThanOrEqual(search.maxY, toggle.minY, "at \(width) pt")
            XCTAssertLessThanOrEqual(search.maxX, width, "at \(width) pt")
            XCTAssertLessThanOrEqual(toggle.maxX, width - 12 - inset + 0.5, "at \(width) pt")
            XCTAssertGreaterThanOrEqual(search.minX, 11.5, "nothing spills past the leading edge at \(width) pt")
        }
        try await read(["Files"], in: window, named: "files-header-narrowest")
        XCTAssertNil(session.oneView, "a stacked preview is the layout's, not a choice")
    }
}
