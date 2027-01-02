import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class SplitSizingTests: RecordedCase {
    func testTypographyUpdatesAcrossNativeSplitsAndMotionHosts() async throws {
        let space = System.uuid(), pane = System.uuid()
        func tree(size: CGFloat) -> some View {
            NativeSplit(first: AnyView(TypographyProbe()), second: AnyView(
                MotionContent(content: AnyView(NativeSplit(first: AnyView(TypographyProbe()),
                    second: AnyView(TypographyProbe()), axis: .rows)),
                    identity: "same", spaceID: space, layout: .pane(pane))), axis: .columns)
                .environment(\.appTypography, AppTypography(contentSize: size))
        }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 440),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let host = NSHostingView(rootView: tree(size: 12.5))
        window.contentView = host
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        for size: CGFloat in [12.5, 22, 8] {
            host.rootView = tree(size: size)
            let expected = AppFont.native(size: size)
            try await TestSupport.eventually {
                let labels = PresentationTestSupport.views(of: NSTextField.self, in: host)
                return labels.count == 3 && labels.allSatisfy { $0.font == expected }
            }
        }
    }

    func testMinimumSizeAccountsForTheWholeLayout() {
        XCTAssertEqual(nested(.columns, count: 3).minimumSize, CGSize(width: 542, height: 120))
        XCTAssertEqual(nested(.columns, count: 4).minimumSize, CGSize(width: 723, height: 120))
        XCTAssertEqual(nested(.rows, count: 4).minimumSize, CGSize(width: 180, height: 483))
        let grid = PaneLayout.split(System.uuid(), .rows, nested(.columns, count: 2), nested(.columns, count: 2))
        XCTAssertEqual(grid.minimumSize, CGSize(width: 361, height: 241))
    }

    func testNestedNativeSplitsPreservePaneMinimaOnResizeAndDividerDrags() {
        let grid = PaneLayout.split(System.uuid(), .rows, nested(.columns, count: 2), nested(.columns, count: 2))
        for layout in [nested(.columns, count: 3), nested(.columns, count: 4), nested(.rows, count: 4), grid] {
            let view = makeView(layout)
            view.frame.size = CGSize(width: layout.minimumSize.width + 300, height: layout.minimumSize.height + 150)
            resize(view)
            assertPaneMinima(view)
            view.frame.size = layout.minimumSize
            resize(view)
            assertPaneMinima(view)
            for split in splits(in: view) {
                let length = (split.isVertical ? split.bounds.width : split.bounds.height) - split.dividerThickness
                for proposed in [CGFloat(0), length] {
                    let position = split.splitView(split, constrainSplitPosition: proposed, ofSubviewAt: 0)
                    split.setPosition(position, ofDividerAt: 0)
                    resize(view)
                    assertPaneMinima(view)
                }
            }
        }
    }

    func testSidebarLeavesEnoughRoomForFourColumnsAndRestoresAfterHiding() {
        let layout = nested(.columns, count: 4)
        let sidebar = TerminalSplitView()
        sidebar.sidebar = true
        sidebar.isVertical = true
        sidebar.dividerStyle = .thin
        sidebar.delegate = sidebar
        sidebar.secondMinimumSize = layout.minimumSize
        sidebar.addArrangedSubview(NSView())
        let content = makeView(layout)
        sidebar.addArrangedSubview(content)
        sidebar.frame.size = CGSize(width: 1200, height: 400)
        resize(sidebar)
        sidebar.frame.size.width = 200 + sidebar.dividerThickness + layout.minimumSize.width
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 200, accuracy: 0.01)
        assertPaneMinima(content)
        sidebar.firstMinimumSize.width = 352
        sidebar.frame.size.width = 352 + sidebar.dividerThickness + layout.minimumSize.width
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 352, accuracy: 0.01)
        assertPaneMinima(content)
        sidebar.setSidebarHidden(true)
        resize(sidebar)
        XCTAssertEqual(content.frame.width, sidebar.bounds.width, accuracy: 0.01)
        assertPaneMinima(content)
        sidebar.setSidebarHidden(false)
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 352, accuracy: 0.01)
        assertPaneMinima(content)
    }

    /// The sidebar column takes the shared sidebar width, whether shown then or later.
    func testSidebarColumnTakesTheSharedSidebarWidth() {
        let sidebar = TerminalSplitView()
        sidebar.sidebar = true
        sidebar.isVertical = true
        sidebar.dividerStyle = .thin
        sidebar.delegate = sidebar
        sidebar.addArrangedSubview(NSView())
        sidebar.addArrangedSubview(NSView())
        sidebar.frame.size = CGSize(width: 1200, height: 400)
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 264, accuracy: 0.01)
        sidebar.applySidebarWidth(300)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 300, accuracy: 0.01)
        sidebar.setSidebarHidden(true)
        sidebar.applySidebarWidth(230)
        sidebar.setSidebarHidden(false)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 230, accuracy: 0.01)
        sidebar.applySidebarWidth(1000)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 340, accuracy: 0.01, "Clamped as a divider drag is")
    }

    /// A narrow window narrows the sidebar first, down to its 200 pt, so the content keeps 420; widened again, the
    /// sidebar returns to the width chosen for it.
    func testANarrowWindowNarrowsTheSidebarBeforeTheContent() {
        let sidebar = TerminalSplitView()
        sidebar.sidebar = true
        sidebar.isVertical = true
        sidebar.dividerStyle = .thin
        sidebar.delegate = sidebar
        sidebar.addArrangedSubview(NSView())
        sidebar.addArrangedSubview(NSView())
        sidebar.frame.size = CGSize(width: 1200, height: 400)
        resize(sidebar)
        sidebar.applySidebarWidth(300)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 300, accuracy: 0.01)
        sidebar.frame.size.width = 620
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 200, accuracy: 0.01)
        XCTAssertGreaterThanOrEqual(sidebar.arrangedSubviews[1].frame.width, 419)
        sidebar.frame.size.width = 700
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 700 - sidebar.dividerThickness - 420, accuracy: 0.01)
        sidebar.frame.size.width = 1200
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 300, accuracy: 0.01, "the chosen width comes back")
    }

    /// A window without room for the column and the content asks for the rail, and for the column again with the room; the
    /// choice between them and the column's width are not its to change.
    func testAWindowTooNarrowForTheColumnAsksForTheRail() async throws {
        let sidebar = TerminalSplitView()
        sidebar.sidebar = true
        sidebar.isVertical = true
        sidebar.dividerStyle = .thin
        sidebar.delegate = sidebar
        sidebar.railWidth = 52
        sidebar.addArrangedSubview(NSView())
        sidebar.addArrangedSubview(NSView())
        var asked: [Bool] = [], chosen: [Bool] = []
        sidebar.onSqueeze = { asked.append($0); sidebar.applyRail($0) }
        sidebar.onRailChange = { chosen.append($0) }
        sidebar.frame.size = CGSize(width: 1200, height: 400)
        resize(sidebar)
        sidebar.applySidebarWidth(300)
        sidebar.frame.size.width = 200 + 420 + sidebar.dividerThickness
        resize(sidebar)
        XCTAssertFalse(sidebar.squeezed)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 200, accuracy: 0.01)
        for width: CGFloat in [600, 235] {
            sidebar.frame.size.width = width
            resize(sidebar)
            try await TestSupport.eventually { asked == [true] }
            XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 52, accuracy: 0.01)
            XCTAssertEqual(sidebar.splitView(sidebar, constrainSplitPosition: 200, ofSubviewAt: 0), 52, "a drag cannot open the column")
        }
        sidebar.frame.size.width = 1200
        resize(sidebar)
        try await TestSupport.eventually { asked == [true, false] }
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 300, accuracy: 0.01)
        XCTAssertTrue(chosen.isEmpty)

        let window = WindowState()
        window.sidebarRail = false
        window.sidebarSqueezed = true
        XCTAssertTrue(window.showsRail)
        XCTAssertFalse(window.sidebarRail, "what was chosen stays")
    }

    /// A drag under halfway between the rail and the column's minimum snaps to the rail, one past it to the column at
    /// its minimum or more; the rail hides and shows as the column does, and the column comes back at its own width,
    /// even one chosen while the rail showed. Beside the rail the strip leading the window starts the rail sooner.
    func testSidebarSnapsToItsRailAndKeepsTheColumnsWidth() {
        let sidebar = TerminalSplitView()
        sidebar.sidebar = true
        sidebar.isVertical = true
        sidebar.dividerStyle = .thin
        sidebar.delegate = sidebar
        sidebar.railWidth = 52
        sidebar.firstMinimumSize.width = 224
        sidebar.addArrangedSubview(NSView())
        sidebar.addArrangedSubview(NSView())
        sidebar.frame.size = CGSize(width: 1200, height: 400)
        resize(sidebar)
        XCTAssertEqual(TerminalSplitView.railSnap(rail: 52, column: 224), 138)
        XCTAssertEqual(sidebar.splitView(sidebar, constrainSplitPosition: 137, ofSubviewAt: 0), 52)
        XCTAssertEqual(sidebar.splitView(sidebar, constrainSplitPosition: 10, ofSubviewAt: 0), 52)
        XCTAssertEqual(sidebar.splitView(sidebar, constrainSplitPosition: 139, ofSubviewAt: 0), 224)
        XCTAssertEqual(sidebar.splitView(sidebar, constrainSplitPosition: 300, ofSubviewAt: 0), 300)
        sidebar.applyRail(true)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 52, accuracy: 0.01)
        sidebar.frame.size.width = 700
        resize(sidebar)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 52, accuracy: 0.01, "A narrow window keeps the rail")
        sidebar.frame.size.width = 1200
        resize(sidebar)
        sidebar.setSidebarHidden(true)
        XCTAssertEqual(sidebar.arrangedSubviews[1].frame.width, 1200, accuracy: 0.01)
        sidebar.setSidebarHidden(false)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 52, accuracy: 0.01, "Shown again, the rail")
        sidebar.applySidebarWidth(300)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 52, accuracy: 0.01)
        sidebar.applyRail(false)
        XCTAssertEqual(sidebar.arrangedSubviews[0].frame.width, 300, accuracy: 0.01, "The column at its own width")

        let window = WindowState()
        window.controlsInset = 85
        window.railWidth = 52
        window.sidebarRail = true
        let leading = TabBarPlacement(titlebar: TitlebarPlacement(leading: true))
        XCTAssertEqual(leading.leading(window, sidebarVisible: true), 85 - 53)
        XCTAssertEqual(leading.leading(window, sidebarVisible: false), 85, "Hidden, the strip leads after the lights")
        window.sidebarRail = false
        XCTAssertEqual(leading.leading(window, sidebarVisible: false), 85)
    }

    /// The server moved the split while its divider was dragged: Escape shows the server's share, not where the drag began.
    func testACancelledDividerDragTakesTheShareGivenMeanwhile() throws {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 700),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let split = TerminalSplitView()
        split.isVertical = true
        split.dividerStyle = .thin
        split.delegate = split
        split.addArrangedSubview(NSView())
        split.addArrangedSubview(NSView())
        window.contentView = split
        window.layoutIfNeeded()
        var commits = 0
        split.onDividerChange = { _ in commits += 1 }
        let length = split.bounds.width - split.dividerThickness
        func share() -> CGFloat { split.arrangedSubviews[0].frame.width / length }
        for given: CGFloat? in [nil, 0.6] {
            split.applyControlledFraction(0.4)
            XCTAssertEqual(share(), 0.4, accuracy: 0.01)
            var dragged = false
            let observer = NotificationCenter.default.addObserver(forName: NSSplitView.didResizeSubviewsNotification, object: split, queue: nil) { _ in
                MainActor.assumeIsolated {
                    guard !dragged else { return }
                    dragged = true
                    split.applyControlledFraction(given)
                }
            }
            defer { NotificationCenter.default.removeObserver(observer) }
            let start = split.convert(NSPoint(x: split.arrangedSubviews[0].frame.maxX + split.dividerThickness / 2, y: split.bounds.midY), to: nil)
            let end = NSPoint(x: start.x + length * 0.1, y: start.y)
            let escape = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: end, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false, keyCode: 53))
            let events = [try PresentationTestSupport.mouseEvent(.leftMouseDragged, in: window, at: end), escape]
            for event in events.reversed() { NSApp.postEvent(event, atStart: true) }
            split.mouseDown(with: try PresentationTestSupport.mouseEvent(.leftMouseDown, in: window, at: start))
            XCTAssertTrue(dragged, "The divider followed the drag")
            XCTAssertEqual(share(), given ?? 0.4, accuracy: 0.01)
        }
        XCTAssertEqual(commits, 0, "A cancelled drag sends the server nothing")
    }

    private func nested(_ axis: SplitAxis, count: Int) -> PaneLayout {
        guard count > 1 else { return .pane(System.uuid()) }
        return .split(System.uuid(), axis, nested(axis, count: count - 1), .pane(System.uuid()))
    }

    private func makeView(_ layout: PaneLayout) -> NSView {
        guard case .split(_, let axis, let first, let second) = layout else { return NSView() }
        let split = TerminalSplitView()
        split.isVertical = axis == .columns
        split.dividerStyle = .thin
        split.delegate = split
        split.firstMinimumSize = first.minimumSize
        split.secondMinimumSize = second.minimumSize
        split.addArrangedSubview(makeView(first))
        split.addArrangedSubview(makeView(second))
        return split
    }

    private func resize(_ view: NSView) {
        guard let split = view as? TerminalSplitView else { return }
        split.resizeSubviews(withOldSize: split.bounds.size)
        split.arrangedSubviews.forEach(resize)
    }

    private func splits(in view: NSView) -> [TerminalSplitView] {
        guard let split = view as? TerminalSplitView else { return [] }
        return [split] + split.arrangedSubviews.flatMap(splits)
    }

    private func assertPaneMinima(_ view: NSView, file: StaticString = #filePath, line: UInt = #line) {
        if let split = view as? TerminalSplitView {
            split.arrangedSubviews.forEach { assertPaneMinima($0, file: file, line: line) }
        } else {
            XCTAssertGreaterThanOrEqual(view.bounds.width + 0.01, PaneLayout.minimumPaneSize.width, file: file, line: line)
            XCTAssertGreaterThanOrEqual(view.bounds.height + 0.01, PaneLayout.minimumPaneSize.height, file: file, line: line)
        }
    }
}

private struct TypographyProbe: NSViewRepresentable {
    @Environment(\.appTypography) private var typography
    func makeNSView(context: Context) -> NSTextField { NSTextField(labelWithString: "Typography") }
    func updateNSView(_ view: NSTextField, context: Context) {
        view.font = AppFont.native(size: typography.contentSize)
    }
}
