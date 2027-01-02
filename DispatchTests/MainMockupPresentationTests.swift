import AppKit
import SwiftUI
import Vision
import XCTest
@testable import DispatchApp

@MainActor
final class MainMockupPresentationTests: RecordedCase {
    func testSidebarPalettesPreserveTerminalSurface() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let runtime = TerminalRuntime.shared, workspace = controller.workspace
        let previousSidebar = SidebarThemeStore.shared.current
        runtime.workspace = workspace; runtime.start(preferences: Preferences())
        workspace.onCloseTabs = { runtime.close($0) }
        controller.settings.values.hideSingleSpace = false
        workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "api-refactor")
        workspace.newTab()
        let tab = try XCTUnwrap(workspace.activeTab)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire {
            window.orderOut(nil); window.contentView = nil; window.close()
            runtime.stop(); HostStats.shared.stop(); SidebarThemeStore.shared.current = previousSidebar
        } }
        try await TestSupport.eventually { runtime.views[tab.id]?.surface != nil }
        let surface = runtime.views[tab.id]?.surface
        let terminal = try XCTUnwrap(runtime.views[tab.id])
        TerminalTestSupport.send("printf 'THEME_%s\\n' READY", to: terminal)
        try await TestSupport.eventually { TerminalTestSupport.screen(terminal: terminal).contains("THEME_READY") }
        for theme in SidebarTheme.allCases {
            controller.settings.values.appTheme = try XCTUnwrap(AppTheme(rawValue: theme.rawValue))
            try runtime.apply(controller.settings.values)
            try await TestSupport.eventually { SidebarThemeStore.shared.current == theme }
            let snapshot = try await capture(window, "main-sidebar-" + theme.rawValue)
            // Nautical's sidebar is the harbour's traffic service: its title, the traffic list and the UTC clock.
            let harbour = ["VTS", "TRAFFIC", "STATUS", "api-refactor", "anchor", "UTC"]
            if theme == .nautical {
                for word in harbour { try PresentationTestSupport.assertText(word, in: snapshot) }
            } else {
                let text = try snapshot.text()
                XCTAssertFalse(text.contains("TRAFFIC"), text)
            }
            XCTAssertTrue(runtime.views[tab.id]?.surface === surface)
            XCTAssertTrue(TerminalTestSupport.screen(terminal: terminal).contains("THEME_READY"))
            XCTAssertEqual(window.appearance?.name, theme.isDark ? .darkAqua : .aqua)
        }
    }

    /// The sidebar matches the terminal (mockups/Mac X1): with a coloured scheme of the app's side the sidebar's empty
    /// area is the terminal's background.
    func testSidebarMatchesTerminalBackground() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { restoreRuntime() }
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let runtime = TerminalRuntime.shared, workspace = controller.workspace
        let previousSidebar = SidebarThemeStore.shared.current
        var preferences = Preferences(); preferences.appTheme = .dark; preferences.theme = "Nord"
        controller.settings.values = preferences
        runtime.workspace = workspace; runtime.start(preferences: preferences)
        workspace.onCloseTabs = { runtime.close($0) }
        controller.settings.values.hideSingleSpace = false
        workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "api-refactor")
        let tab = try XCTUnwrap(workspace.activeTab)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer {
            window.orderOut(nil); window.contentView = nil; window.close()
            runtime.stop(); HostStats.shared.stop(); SidebarThemeStore.shared.current = previousSidebar
        }
        try await TestSupport.eventually { runtime.views[tab.id]?.surface != nil }
        // The sidebar's empty middle, and the terminal's empty lower right, in window points (bottom-left origin).
        func colors(_ snapshot: PresentationTestSupport.Snapshot) throws -> (sidebar: NSColor, terminal: NSColor) {
            let bounds = try XCTUnwrap(window.contentView).bounds
            let scale = CGFloat(snapshot.bitmap.pixelsHigh) / bounds.height
            func at(_ x: CGFloat, _ y: CGFloat) throws -> NSColor {
                try XCTUnwrap(snapshot.bitmap.colorAt(x: Int(x * scale), y: Int((bounds.height - y) * scale))?.usingColorSpace(.sRGB))
            }
            return (try at(130, 300), try at(bounds.width - 60, 60))
        }
        func distance(_ a: NSColor, _ b: NSColor) -> CGFloat {
            max(abs(a.redComponent - b.redComponent), abs(a.greenComponent - b.greenComponent), abs(a.blueComponent - b.blueComponent))
        }
        let on = try colors(try await capture(window, "main-sidebar-follows-nord"))
        XCTAssertLessThan(distance(on.sidebar, on.terminal), 0.02, "The sidebar is the terminal's background: \(on)")
    }

    func testMainEmptyReducedFlatTreeAndCustomSplitStates() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        let workspace = controller.workspace
        runtime.workspace = workspace; runtime.start(preferences: Preferences.flat)
        workspace.onCloseTabs = { runtime.close($0) }
        controller.settings.values.hideSingleSpace = true
        controller.settings.values.spaceOrder = .flat
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; runtime.stop(); HostStats.shared.stop() } }
        let empty = try await capture(window, "main-empty").text()
        // Vision may split a centered heading into observations interleaved with
        // the buttons below it. Check the visible words without assuming OCR order.
        let emptyWords = Set(empty.split(whereSeparator: { !$0.isLetter }).map(String.init))
        XCTAssertTrue(Set(["A", "space", "to", "work"]).isSubset(of: emptyWords), empty)
        XCTAssertTrue(empty.contains("New Space"), empty)
        XCTAssertTrue(empty.contains("New Tab"), empty)
        workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "api-refactor")
        let firstSpace = workspace.selectedSpace!
        let firstTab = try XCTUnwrap(workspace.activeTab)
        let reduced = try await capture(window, "main-single").text()
        XCTAssertFalse(reduced.contains("+ space")); XCTAssertFalse(reduced.contains("urgency"))
        workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "ci-fix")
        workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "scratch")
        workspace.selectSpace(firstSpace)
        for _ in 0..<3 { workspace.newTab() }
        for (index, tab) in workspace.currentTabs.enumerated() { workspace.updateTab(tab.id, customTitle: ["billing", "tests", "docs", "shell"][index]) }
        let flat = try await capture(window, "main-flat").text()
        // Flat order's New Space is "+ space" under the list (tree's is a heading's + under the pointer: NewSpacePresentationTests).
        for label in ["api-refactor", "ci-fix", "scratch", "+ space"] { XCTAssertTrue(flat.contains(label), flat) }
        XCTAssertFalse(flat.contains("single"), "The default layout control is icon-only")
        controller.settings.values.spaceOrder = .tree
        let treeSnapshot = try await capture(window, "main-tree")
        let tree = try sidebarText(treeSnapshot, window: window)
        XCTAssertFalse(tree.contains("this Mac")); XCTAssertTrue(tree.contains("LOCAL"), tree)
        XCTAssertFalse(tree.contains("+ local"), tree)
        let original = workspace.allTabIDs
        workspace.applyLayout(.grid)
        _ = try await capture(window, "main-grid")
        XCTAssertEqual(workspace.allTabIDs, original)
        XCTAssertNotNil(runtime.views[firstTab.id]?.surface)
        window.setContentSize(NSSize(width: 700, height: 520))
        _ = try await capture(window, "main-narrow-grid")
        XCTAssertEqual(workspace.allTabIDs, original)
    }

    func testLayoutControlRemainsInGeometricTopRightForCustomSplits() {
        let a = System.uuid(), b = System.uuid(), c = System.uuid(), d = System.uuid()
        let rows = PaneLayout.split(System.uuid(), .rows, .pane(a), .pane(b))
        XCTAssertEqual(rows.topRightPaneID, a)
        let grid = PaneLayout.split(System.uuid(), .rows,
            .split(System.uuid(), .columns, .pane(a), .pane(b)),
            .split(System.uuid(), .columns, .pane(c), .pane(d)))
        XCTAssertEqual(grid.topRightPaneID, b, "Custom split placement cannot depend on a preset label")
        let side = PaneLayout.split(System.uuid(), .columns, .pane(a), .split(System.uuid(), .rows, .pane(b), .pane(c)))
        XCTAssertEqual(side.topRightPaneID, b)
    }

    /// A split pane's strip narrower than 320 pt still offers the overflow menu once its tabs overflow: it is the
    /// only way to the tabs scrolled out of so narrow a strip.
    func testANarrowSplitPanesStripOffersTheOverflowMenu() async throws {
        let app = try await TmuxWalkthrough(server: false, liquidGlass: false)
        defer { await AppReplay.retire { await app.close() } }
        app.window.setContentSize(NSSize(width: 620, height: 500))
        // A split moves a tab beside its pane: two tabs, then the split, then more tabs in the focused (narrow) pane.
        app.workspace.newTab()
        app.workspace.split(.columns)
        try await TestSupport.eventually { app.workspace.current?.panes.count == 2 }
        for _ in 0..<6 { app.workspace.newTab() }
        try await TestSupport.eventually(diagnostic: "overflow \(PresentationTestSupport.accessibilityFrames("tab-overflow", in: app.window))") {
            app.window.contentView?.layoutSubtreeIfNeeded()
            return !PresentationTestSupport.accessibilityFrames("tab-overflow", in: app.window).isEmpty
        }
        // Two panes in a 620 pt window: each strip is under 320 pt, where the menu used to be left out.
        XCTAssertEqual(app.workspace.current?.panes.count, 2)
        XCTAssertLessThanOrEqual(try XCTUnwrap(app.window.contentView).bounds.width, 620)
        _ = try await PresentationTestSupport.capture(app.window, named: "narrow-split-overflow", in: "ui-audit")
    }

    func testOverflowAttentionJumpSwitcherAndLastSpaceShortcut() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let runtime = TerminalRuntime.shared, controller = AppDelegate()
        controller.settings.values = Preferences.flat
        let workspace = controller.workspace
        runtime.workspace = workspace; runtime.start(preferences: Preferences.flat)
        workspace.onCloseTabs = { runtime.close($0) }
        controller.settings.values.hideSingleSpace = false
        controller.settings.values.spaceOrder = .flat
        for index in 1...24 {
            workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "project-\(index)")
        }
        let first = workspace.spaces[0], last = workspace.spaces[23]
        workspace.selectSpace(first.id)
        // Short, zero-padded titles fit a minimum-width tab untruncated, and none is a prefix of another.
        for index in 1...13 { workspace.newTab(); workspace.updateTab(workspace.activeTab!.id, customTitle: String(format: "job-%02d", index)) }
        let original = workspace.allTabIDs
        let hiddenTab = runtime.chat.session(for: first.panes[0].selected)
        hiddenTab.approvals.append(PendingApproval(key: "hidden-tab", operation: "swift test") { _ in })
        let pending = runtime.chat.session(for: last.panes[0].selected)
        pending.approvals.append(PendingApproval(key: "hidden", operation: "swift build") { _ in })
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 540), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; runtime.stop(); HostStats.shared.stop() } }
        let beforeSnapshot = try await capture(window, "main-overflow")
        // Vision can omit the selected label when it segments the shell prompt and strip as one column.
        // Read the top of the pane separately as well, from the same unaltered WindowServer pixels.
        let tabStrip = CGRect(x: 0.22, y: 0.90, width: 0.78, height: 0.10)
        let before = try beforeSnapshot.text() + " " + beforeSnapshot.text(in: tabStrip)
        XCTAssertTrue(before.contains("more"), before)
        let sidebar = try sidebarText(beforeSnapshot, window: window)
        XCTAssertTrue(sidebar.contains("needs you"), sidebar)
        XCTAssertTrue(before.lowercased().contains("job-13"), "Selected overflowing tab must stay visible: \(before)") // Vision may read "Job"
        // The overflow pill's left side pages the strip back to the tabs scrolled
        // out before the selected one, without changing the selection.
        func visibleJobs(_ text: String) -> [Int] {
            text.matches(of: /job-(\d\d)/.ignoresCase()).compactMap { Int($0.1) }
        }
        let firstVisible = try XCTUnwrap(visibleJobs(before).min(), before)
        XCTAssertGreaterThan(firstVisible, 1, "Earlier tabs are scrolled out: \(before)")
        let split = try XCTUnwrap(PresentationTestSupport.views(of: TerminalSplitView.self, in: XCTUnwrap(window.contentView)).first { $0.sidebar })
        let pane = try XCTUnwrap(split.arrangedSubviews.last)
        let terminal = try XCTUnwrap(workspace.activeSurfaceID.flatMap { runtime.views[$0] })
        // The glass sidebar overlays the split; its second view includes the sidebar's width.
        let point = NSPoint(x: terminal.convert(.zero, to: nil).x + Chrome.stripInset + 10,
            y: pane.convert(NSPoint(x: 0, y: pane.isFlipped ? 15 : pane.bounds.height - 15), to: nil).y)
        try PresentationTestSupport.click(window, at: point)
        var earlier = ""
        try await TestSupport.eventually(diagnostic: "Earlier tabs: \(earlier)") {
            earlier = try await PresentationTestSupport.capture(window).text()
            return visibleJobs(earlier).contains { $0 < firstVisible }
        }
        _ = try await capture(window, "main-overflow-previous-tab")
        XCTAssertEqual(workspace.activeTab?.label, "job-13")
        XCTAssertTrue(hiddenTab.approvals[0].pending)
        hiddenTab.approvals[0].resolve(.deny)
        _ = try await capture(window, "main-overflow-resolved-tab")
        // ⌘J is the Navigate menu's Next Attention.
        controller.nextAttention()
        let after = try await capture(window, "main-overflow-jump").text()
        XCTAssertEqual(workspace.selectedSpace, last.id)
        XCTAssertFalse(after.contains("needs you"), "The hidden-row attention badge clears after jumping. \(after)")
        XCTAssertTrue(pending.approvals[0].pending, "Navigation must not decide an approval")
        XCTAssertEqual(workspace.allTabIDs, original)
        for index in 25...44 { workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "project-\(index)") }
        _ = try await capture(window, "main-overflow-search")
        let root = try XCTUnwrap(window.contentView)
        let field = try await PresentationTestSupport.openSpaceSearch(controller, in: root)
        window.makeFirstResponder(field)
        XCTAssertEqual(workspace.spaces.count, 44)
        let shortcut = NSMenuItem(); shortcut.tag = 0; controller.selectSpace(shortcut)
        shortcut.tag = 8; controller.selectSpace(shortcut)
        XCTAssertEqual(workspace.selectedSpace, workspace.spaces.last?.id, "Control-9 always selects the last space")
    }

    /// The sidebar at its rail (mockups/Mac R1): a disc per space under the title row, which leads after the traffic
    /// lights with the sidebar toggle and the strip; a click on a disc shows its space, and its card names it beside
    /// the rail. Out of the rail, the column comes back at its own width.
    func testSidebarRailListsSpacesUnderTheTitleRow() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let runtime = TerminalRuntime.shared, workspace = controller.workspace
        runtime.workspace = workspace; runtime.start(preferences: Preferences())
        workspace.onCloseTabs = { runtime.close($0) }
        controller.settings.values.hideSingleSpace = false
        for name in ["api-refactor", "docs", "billing"] {
            workspace.newSpace(); workspace.renameSpace(workspace.selectedSpace!, to: name)
        }
        let first = workspace.spaces[0], docs = workspace.spaces[1]
        workspace.selectSpace(first.id)
        workspace.newTab()
        controller.windowState.sidebarRail = true
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740), styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close(); runtime.stop(); HostStats.shared.stop() } }
        let tab = try XCTUnwrap(workspace.activeTab)
        try await TestSupport.eventually { runtime.views[tab.id]?.surface != nil }
        let root = try XCTUnwrap(window.contentView)
        let split = try XCTUnwrap(PresentationTestSupport.views(of: TerminalSplitView.self, in: root).first { $0.sidebar })
        let rail = SpaceSidebar.railWidth(AppTypography(contentSize: controller.settings.values.fontSize))
        try await TestSupport.eventually { abs(split.arrangedSubviews[0].frame.width - rail) < 0.5 }
        XCTAssertTrue(controller.sidebarRail)
        XCTAssertFalse(controller.sidebarExpanded)
        _ = try await capture(window, "main-sidebar-rail")
        // Each space's row on the rail: its reorder view carries the rail's card.
        var rows: [ReorderTrackingView] = []
        try await TestSupport.eventually {
            rows = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).filter { $0.configuration.spaceHover?.rail != nil }
            return rows.count == 3
        }
        XCTAssertEqual(rows.compactMap { $0.configuration.spaceHover?.rail?.name }, ["api-refactor", "docs", "billing"])
        let docsRow = try XCTUnwrap(rows.first { $0.configuration.spaceHover?.rail?.name == "docs" })
        XCTAssertLessThanOrEqual(docsRow.convert(docsRow.bounds, to: nil).maxX, rail + 0.5)
        let centre = docsRow.convert(NSPoint(x: docsRow.bounds.midX, y: docsRow.bounds.midY), to: nil)
        try PresentationTestSupport.click(window, at: centre)
        try await TestSupport.eventually { workspace.selectedSpace == docs.id }
        docsRow.hover.present(from: docsRow)
        let panel = try XCTUnwrap(docsRow.hover.panel)
        XCTAssertGreaterThanOrEqual(panel.frame.minX, window.convertToScreen(docsRow.convert(docsRow.bounds, to: nil)).maxX)
        _ = try await capture(window, "main-sidebar-rail-card")
        docsRow.hover.dismiss()
        // A split space (the first, with two tabs): the title row's corner under the traffic lights stays clear of the
        // focused pane's edge.
        workspace.selectSpace(first.id)
        workspace.split(.columns)
        try await TestSupport.eventually { workspace.current?.panes.count == 2 && workspace.activeTab.map { runtime.views[$0.id]?.surface != nil } == true }
        workspace.selectPane(at: 0)
        _ = try await capture(window, "main-sidebar-rail-split")
        // In full screen the rail leads with the sidebar toggle, a plain control rather than a disc, and the edge
        // reveal's button stays hidden rather than drawing a second toggle over it.
        controller.windowState.isFullScreen = true
        var reveal: [Bool] = []
        try await TestSupport.eventually(diagnostic: "the edge reveal's button hidden: \(reveal)") {
            reveal = PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).map(\.button.isHidden)
            return abs(split.arrangedSubviews[0].frame.width - rail) < 0.5 && reveal == [true]
        }
        _ = try await capture(window, "main-sidebar-rail-full-screen")
        controller.windowState.isFullScreen = false
        controller.windowState.sidebarRail = false
        try await TestSupport.eventually { abs(split.arrangedSubviews[0].frame.width - controller.windowState.sidebarWidth) < 0.5 }
        XCTAssertTrue(controller.sidebarExpanded)

        // In the light app a dark scheme's background, as the terminal has it.
        controller.windowState.sidebarRail = true
        for name in ["Root Access", "Red Alert", "Bluescreen"] {
            var preferences = Preferences()
            preferences.appTheme = .light; preferences.lightTheme = name
            SidebarThemeStore.shared.current = .light
            window.appearance = NSAppearance(named: .aqua)
            try runtime.apply(preferences)
            XCTAssertTrue(Chrome.rail.isDark, name)
            _ = try await capture(window, "main-sidebar-rail-" + name.lowercased().replacingOccurrences(of: " ", with: "-"))
        }
    }

    private func sidebarText(_ snapshot: PresentationTestSupport.Snapshot, window: NSWindow) throws -> String {
        // Keep terminal text from interleaving with sidebar rows in Vision's
        // reading order. These fixtures use the standard 264-point sidebar.
        let width = try XCTUnwrap(window.contentView).bounds.width
        return try snapshot.text(in: CGRect(x: 0, y: 0, width: 264 / width, height: 1))
    }

    private func capture(_ window: NSWindow, _ name: String) async throws -> PresentationTestSupport.Snapshot {
        try await Task.sleep(for: .milliseconds(450))
        return try await PresentationTestSupport.capture(window, named: name)
    }
}
