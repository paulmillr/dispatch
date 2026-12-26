import AppKit
import DispatchCore
import SwiftUI
import XCTest
@testable import DispatchApp

/// Settings › Vertical tabs: no tab strips; the sidebar lists every space, the shown one's tabs under it (SpaceTabsList).
@MainActor
final class VerticalTabsTests: RecordedCase {
    /// Off by default, and stored under the key of the mode it replaced (tabs only), so a choice made there carries over.
    func testPreferenceCarriesOverTheTabsOnlyChoice() throws {
        func decode(_ json: String) throws -> Preferences { try JSONDecoder().decode(Preferences.self, from: Data(json.utf8)) }
        XCTAssertFalse(try decode("{}").verticalTabs)
        XCTAssertTrue(try decode(#"{"tabsOnly":true}"#).verticalTabs)
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        var preferences = store.values
        preferences.verticalTabs = true
        try store.save(preferences)
        XCTAssertTrue(SettingsStore(file: file).values.verticalTabs)
        XCTAssertTrue(String(decoding: try JSONEncoder().encode(preferences), as: UTF8.self).contains(#""tabsOnly":true"#))
    }

    /// Where a tab is (mockups/Mac U11 B): the space's folder is where most of its tabs are, and only a tab elsewhere
    /// gets a line, its folder's name; a plain SSH tab on another host names that host alone.
    func testOnlyATabElsewhereSaysWhereItIs() async throws {
        let restore = TestSupport.preserveRuntime(); defer { restore() }
        let workspace = Workspace()
        TerminalRuntime.shared.workspace = workspace
        workspace.verticalTabs = true
        workspace.newLocalSpace(); workspace.newTab(); workspace.newTab()
        let space = try XCTUnwrap(workspace.current)
        let home = System.home.path
        for (tab, folder) in zip(space.tabs, ["/src/api/", "/src/billing", "/src/billing"]) {
            workspace.updateTab(tab.id, directory: home + folder)
        }
        try await TestSupport.eventually { workspace.liveTab(space.tabs[0].id)?.directory == home + "/src/api/" }
        let live = workspace.liveSpace(space)
        XCTAssertEqual(SpaceTabPlace.spaceDirectory(live, in: workspace)?.path, home + "/src/billing", "Where most tabs are")
        let lines = workspace.sidebarTabs(in: live).map { SpaceTabPlace.elsewhere($0, in: live, workspace: workspace) }
        XCTAssertEqual(lines, [SpaceTabPlace.Line(host: nil, folder: "api", path: home + "/src/api"), nil, nil])

        let host = HostRecord(id: .authenticated("fixture"), name: "build-box", destinations: ["ops@10.0.0.12"], order: 0)
        XCTAssertEqual(SpaceTabPlace.line(own: nil, space: (home + "/src/billing", home), otherHost: host),
                       SpaceTabPlace.Line(host: host, folder: nil, path: nil), "A plain SSH tab: its host, no folder known")
        XCTAssertNil(SpaceTabPlace.line(own: (home, home), space: (home, home), otherHost: nil))
        XCTAssertEqual(SpaceTabPlace.line(own: (home, home), space: (home + "/src", home), otherHost: nil)?.folder, "~")
        XCTAssertNil(SpaceTabPlace.line(own: (home + "/src/api", home), space: (home + "/src/billing", home), otherHost: nil, title: "api"),
                     "A title that names the folder says it already")
        XCTAssertEqual(SpaceHoverDetails.distinct("billing", from: "billing"), nil)
        XCTAssertEqual(SpaceHoverDetails.distinct("billing", from: "Invoices"), "billing")
    }

    /// The column keeps every space's row: the shown space's tabs open under its own, before the next space's, and close
    /// as another is shown. Its last line makes a tab; a search lists the spaces alone; a split gets its panes' headings.
    func testTheColumnListsEverySpaceAndTheShownOnesTabs() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        workspace.verticalTabs = true
        runtime.workspace = workspace
        runtime.start(preferences: controller.settings.values)
        defer { runtime.stop(); HostStats.shared.stop() }
        workspace.onCloseTabs = { runtime.close($0) }
        var spaces: [UUID] = []
        for (name, tabs) in [("api", 3), ("docs", 1), ("website", 2)] {
            workspace.newLocalSpace()
            let id = try XCTUnwrap(workspace.selectedSpace)
            workspace.renameSpace(id, to: name)
            for _ in 1..<tabs { workspace.newTab() }
            spaces.append(id)
        }
        workspace.selectSpace(spaces[0])
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 640),
                                styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings,
                                                              controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil; window.close() }
        let root = try XCTUnwrap(window.contentView)
        /// The column's rows from the top: spaces and tabs.
        func rows() -> [UUID] {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).compactMap { view -> (CGFloat, UUID)? in
                let y = -view.convert(view.bounds, to: nil).midY
                switch view.configuration.item {
                case .space(let id), .tab(let id): return (y, id)
                default: return nil
                }
            }.sorted { $0.0 < $1.0 }.map(\.1)
        }
        func tabs(_ space: UUID) -> [UUID] {
            workspace.spaces.first { $0.id == space }.map { workspace.sidebarTabs(in: $0).map(\.id) } ?? []
        }
        func capture(_ name: String) async throws {
            try await Task.sleep(for: .milliseconds(400))
            _ = try await PresentationTestSupport.capture(window, named: name, in: "sidebar-validation")
        }
        try await TestSupport.eventually(diagnostic: "\(rows())") { rows() == [spaces[0]] + tabs(spaces[0]) + spaces[1...] }
        try await capture("column-tray")
        // The layout picker is on the space's row, before its shortcut, and takes its own click.
        let picker = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("layout-picker", in: window).first)
        let api = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("space-\(spaces[0])", in: window).first)
        XCTAssertEqual(PresentationTestSupport.accessibilityFrames("layout-picker", in: window).count, 1)
        XCTAssertEqual(picker.midY, api.midY, accuracy: 1.5)
        XCTAssertGreaterThan(picker.minX, api.midX); XCTAssertLessThan(picker.maxX, api.maxX - 20, "before the shortcut")
        func menu() -> NSWindow? {
            (window.childWindows ?? []).first { !PresentationTestSupport.accessibilityFrames("layout-option-\(LayoutPreset.columns.rawValue)", in: $0).isEmpty }
        }
        try PresentationTestSupport.click(window, at: NSPoint(x: picker.midX, y: picker.midY))
        try await TestSupport.eventually(diagnostic: "no layout menu") { menu() != nil }
        XCTAssertEqual(workspace.selectedSpace, spaces[0])
        try PresentationTestSupport.click(window, at: NSPoint(x: picker.midX, y: picker.midY))
        try await TestSupport.eventually(diagnostic: "the menu stayed") { menu() == nil }
        /// The heights of the first space's tab rows; one says its folder on a second line.
        func heights() -> [CGFloat] {
            root.layoutSubtreeIfNeeded()
            return tabs(spaces[0]).compactMap { id in
                PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).first { $0.configuration.item == .tab(id) }?.bounds.height
            }
        }
        // The folder's line comes with the shell's first report.
        try await TestSupport.eventually(diagnostic: "no two-line row: \(heights())") { heights().max() ?? 0 > heights().min() ?? 0 }
        let grouped = heights()

        // A click on another space's row opens its tabs there; the first keeps its row.
        let docs = try XCTUnwrap(PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).first {
            $0.configuration.item == .space(spaces[1])
        })
        try PresentationTestSupport.click(window, at: docs.convert(NSPoint(x: docs.bounds.midX, y: docs.bounds.midY), to: nil))
        try await TestSupport.eventually(diagnostic: "\(rows())") { rows() == [spaces[0], spaces[1]] + tabs(spaces[1]) + [spaces[2]] }
        try await Task.sleep(for: .milliseconds(300))
        // New Tab shows on the open space's row while the pointer is over the space or its tabs, moving nothing.
        func plusFrame() -> NSRect? { PresentationTestSupport.accessibilityFrames("sidebar-new-tab", in: window).first }
        XCTAssertNil(plusFrame(), "only under the pointer")
        let lone = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-tab-\(tabs(spaces[1])[0])", in: window).first)
        let open = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("space-\(spaces[1])", in: window).first)
        let trackers = PresentationTestSupport.views(of: PointerTracker.TrackingView.self, in: root)
        let tray = try XCTUnwrap(trackers.first {
            let frame = $0.convert($0.bounds, to: nil)
            return frame.contains(NSPoint(x: lone.midX, y: lone.midY)) && frame.contains(NSPoint(x: open.midX, y: open.midY))
        }, "a tracker over the space and its tabs")
        tray.changed(true)
        try await TestSupport.eventually(diagnostic: "no + under the pointer") { plusFrame() != nil }
        let plus = try XCTUnwrap(plusFrame())
        XCTAssertEqual(plus.midY, open.midY, accuracy: 1.5)
        XCTAssertEqual(PresentationTestSupport.accessibilityFrames("space-\(spaces[1])", in: window).first, open)
        try await capture("column-tray-hover")
        try PresentationTestSupport.click(window, at: NSPoint(x: plus.midX, y: plus.midY))
        try await TestSupport.eventually(diagnostic: "\(rows())") {
            tabs(spaces[1]).count == 2 && rows() == [spaces[0], spaces[1]] + tabs(spaces[1]) + [spaces[2]]
        }

        workspace.selectSpace(spaces[2])
        workspace.split(.columns)
        // The tabs of the space left fade out first.
        try await TestSupport.eventually(diagnostic: "every space's row, the last one's tabs under it: \(rows())") {
            rows() == spaces + tabs(spaces[2])
        }
        try await capture("column-tray-split")
        controller.settings.values.spaceOrder = .flat
        try await TestSupport.eventually { workspace.spaceOrder == .flat && rows() == spaces + tabs(spaces[2]) }
        try await capture("column-tray-flat")
        workspace.selectSpace(spaces[0])
        try await TestSupport.eventually(diagnostic: "rows \(heights()), grouped \(grouped)") { heights() == grouped }
        let themes = SidebarThemeStore.shared, theme = themes.current
        defer { themes.current = theme }
        themes.current = .light
        try await capture("column-tray-light")
        themes.current = .nautical
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("space-\(spaces[2])", in: window).count == 1 }
        XCTAssertFalse(PresentationTestSupport.accessibilityFrames("sidebar-space-tabs", in: window).isEmpty, "Nautical too")
        try await capture("column-tray-nautical")
    }

    /// A host heading's + shows bare while the pointer is anywhere over the heading; only on the + itself does it stand on
    /// glass, as the host's mark beside it does. With the real pointer, whose place decides both.
    func testTheHeadingsPlusStandsOnGlassUnderThePointer() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        workspace.newLocalSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 264, height: 240), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        SidebarThemeStore.shared.current = .light
        window.appearance = NSAppearance(named: .aqua)
        window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil }
        let root = try XCTUnwrap(window.contentView)
        func frame(_ view: NSView) -> NSRect { view.convert(view.bounds, to: nil) }
        func trackers() -> [PointerTracker.TrackingView] {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: PointerTracker.TrackingView.self, in: root)
        }
        try await TestSupport.eventually { !trackers().isEmpty }
        NSApp.activate(ignoringOtherApps: true)
        try await TestSupport.eventually { NSApp.isActive && window.isKeyWindow }
        func point(_ to: NSPoint) throws {
            let screen = window.convertPoint(toScreen: to), desktop = try XCTUnwrap(NSScreen.screens.first)
            let cursor = CGPoint(x: screen.x, y: desktop.frame.maxY - screen.y)
            XCTAssertEqual(CGWarpMouseCursorPosition(cursor), .success)
            try XCTUnwrap(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: cursor, mouseButton: .left)).postToPid(getpid())
            window.sendEvent(try PresentationTestSupport.mouseEvent(.mouseMoved, in: window, at: to))
        }
        let heading = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("host-card-local", in: window).first)
        func plus() -> PointerTracker.TrackingView? { trackers().first { frame($0).width < 40 } }
        /// The tone inside the +'s circle, clear of its lines.
        func ground(_ name: String) async throws -> CGFloat {
            try await Task.sleep(for: .milliseconds(400))
            let bitmap = try await PresentationTestSupport.capture(window, named: "heading-plus-\(name)", in: "sidebar-validation").bitmap
            let scale = CGFloat(bitmap.pixelsWide) / root.bounds.width, circle = frame(try XCTUnwrap(plus()))
            return try XCTUnwrap(bitmap.colorAt(x: Int((circle.midX + circle.width * 0.28) * scale),
                                                y: Int((root.bounds.height - circle.midY - circle.height * 0.24) * scale))?.usingColorSpace(.sRGB)).brightnessComponent
        }
        // On the host's name: the + shows, bare.
        try point(NSPoint(x: heading.minX + 14, y: heading.midY))
        try await TestSupport.eventually { plus() != nil }
        let rest = try await ground("rest")
        XCTAssertEqual(plus()?.inside, false, "the pointer is on the name")
        // Just beside the button, still off it.
        let circle = frame(try XCTUnwrap(plus()))
        try point(NSPoint(x: circle.minX - 5, y: circle.midY))
        let beside = try await ground("beside")
        XCTAssertEqual(plus()?.inside, false)
        XCTAssertEqual(beside, rest, accuracy: 0.01)
        // On it: glass.
        try point(NSPoint(x: circle.midX, y: circle.midY))
        try await TestSupport.eventually { plus()?.inside == true }
        let hovered = try await ground("hover")
        XCTAssertGreaterThan(abs(hovered - rest), 0.01, "\(rest) \(hovered)")
        // Back on the name: bare again.
        try point(NSPoint(x: heading.minX + 14, y: heading.midY))
        try await TestSupport.eventually { plus()?.inside == false }
        let left = try await ground("left")
        XCTAssertEqual(left, rest, accuracy: 0.01)
    }

    /// A split has a row per pane, the tab it shows; the focused pane alone lists its other tabs, in order, and another's
    /// count on its row, whose click focuses the pane and opens it.
    func testASplitsPanesFoldTheirOtherTabs() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let controller = AppDelegate(), workspace = controller.workspace, chat = TerminalRuntime.shared.chat
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        // The runtime gives a workspace its own preferences, so the choice comes after.
        TerminalRuntime.shared.workspace = workspace
        workspace.verticalTabs = true
        workspace.newLocalSpace()
        for _ in 0..<3 { workspace.newTab() }
        let titles = ["Fix the invoice rounding in every report", "server", "Review the parser", "notes"]
        for (tab, title) in zip(try XCTUnwrap(workspace.current).tabs, titles) { workspace.updateTab(tab.id, customTitle: title) }
        workspace.split(.columns)
        func panes() throws -> [SpaceTabsList.SplitPane] {
            let space = workspace.liveSpace(try XCTUnwrap(workspace.current))
            return SpaceTabsList.panes(of: space, tabs: workspace.sidebarTabs(in: space))
        }
        func rows(_ pane: SpaceTabsList.SplitPane) throws -> (tabs: [SidebarTab], shown: UUID?, hidden: [SidebarTab]) {
            SpaceTabsList.rows(of: pane, in: workspace.liveSpace(try XCTUnwrap(workspace.current)))
        }
        // The pane holding several tabs, and the one that has focus after it.
        let index = try XCTUnwrap(try panes().firstIndex { $0.tabs.count > 1 })
        let many = try panes()[index], other = try panes()[1 - index]
        workspace.selectPane(at: index)
        // The focused pane lists its tabs from the shown one round, so its row is first and ⌘] still steps down.
        let ids = many.tabs.map(\.id), start = try XCTUnwrap(ids.firstIndex(of: XCTUnwrap(workspace.activeTab?.id)))
        XCTAssertGreaterThan(start, 0, "The shown tab is not the pane's first")
        let opened = Array(ids[start...] + ids[..<start])
        XCTAssertEqual(try rows(panes()[index]).tabs.map(\.id), opened)
        XCTAssertTrue(try rows(panes()[index]).hidden.isEmpty)
        workspace.selectPane(at: 1 - index)
        let folded = try rows(panes()[index])
        XCTAssertEqual(folded.tabs.map(\.id), [try XCTUnwrap(folded.shown)])
        XCTAssertEqual(folded.hidden.map(\.id), many.tabs.map(\.id).filter { $0 != folded.shown })

        // A reply finished behind the "+": its mark shows on the row.
        let unread = chat.session(for: try XCTUnwrap(folded.hidden.first).id)
        unread.active = true; unread.hasNewMessages = true
        defer { chat.close(folded.hidden[0].id) }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 264, height: 360),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.orderOut(nil); window.contentView = nil }
        for theme in [SidebarTheme.light, .dark] {
            SidebarThemeStore.shared.current = theme
            window.appearance = NSAppearance(named: theme.isDark ? .darkAqua : .aqua)
            for (name, pane) in [("folded", 1 - index), ("open", index)] {
                workspace.selectPane(at: pane)
                window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings, controller: controller))
                window.makeKeyAndOrderFront(nil)
                func listed() -> [UUID] {
                    window.contentView?.layoutSubtreeIfNeeded()
                    return PresentationTestSupport.views(of: ReorderTrackingView.self, in: window.contentView!).compactMap {
                        if case .tab(let id) = $0.configuration.item { return id } else { return nil }
                    }
                }
                let expected = name == "open" ? many.tabs.count + other.tabs.count : 2
                try await Task.sleep(for: .milliseconds(400))
                _ = try await PresentationTestSupport.capture(window, named: "column-panes-\(name)-\(theme.rawValue)", in: "sidebar-validation")
                try await TestSupport.eventually(diagnostic: "\(name): \(listed().count) of \(expected); \(PresentationTestSupport.accessibilityIdentifiers(in: window))") { listed().count == expected }
            }
        }
        // A click on a folded pane's row focuses it.
        workspace.selectPane(at: 1 - index)
        let row = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-tab-\(try XCTUnwrap(folded.shown))", in: window).first)
        let listing = try XCTUnwrap(window.contentView)
        func listed() -> [(id: UUID, y: CGFloat)] {
            listing.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: ReorderTrackingView.self, in: listing).compactMap { view -> (UUID, CGFloat)? in
                if case .tab(let id) = view.configuration.item { return (id, -view.convert(view.bounds, to: nil).midY) } else { return nil }
            }.sorted { $0.1 < $1.1 }
        }
        let shown = try XCTUnwrap(folded.shown), place = try XCTUnwrap(listed().first { $0.id == shown }).y
        try PresentationTestSupport.click(window, at: NSPoint(x: row.midX, y: row.midY))
        try await TestSupport.eventually { workspace.current?.focusedPane == many.id }
        // Its row never moves while the pane opens under it.
        for _ in 0..<20 {
            XCTAssertEqual(try XCTUnwrap(listed().first { $0.id == shown }).y, place, accuracy: 0.5)
            try await Task.sleep(for: .milliseconds(16))
        }
        func pane() -> [UUID] { listed().map(\.id).filter(ids.contains) }
        try await TestSupport.eventually(diagnostic: "\(pane()) for \(opened)") { pane() == opened }
        // Another tab chosen in the open pane: nothing is reordered; coming back to the pane starts from that one.
        workspace.selectTab(opened[1])
        try await Task.sleep(for: .milliseconds(250))
        XCTAssertEqual(pane(), opened)
        workspace.selectPane(at: 1 - index)
        try await TestSupport.eventually(diagnostic: "\(pane())") { pane() == [opened[1]] }
        workspace.selectPane(at: index)
        try await TestSupport.eventually(diagnostic: "\(pane())") { pane() == [opened[1], opened[2], opened[0]] }
    }

    /// A space's tabs list in its panes' reading order, each pane's in order; the listed tab that is active is the
    /// focused pane's, and choosing one selects its pane. Splitting keeps every tab: no tab moves to make a row.
    func testSidebarListsTheSpacesTabsByPane() throws {
        let workspace = Workspace()
        workspace.verticalTabs = true
        workspace.newSpace()
        let first = try XCTUnwrap(workspace.activeTab?.id)
        workspace.newTab()
        let second = try XCTUnwrap(workspace.activeTab?.id)
        workspace.newSpace()
        let other = try XCTUnwrap(workspace.activeTab?.id)
        let space = try XCTUnwrap(workspace.spaces.first { $0.tabs.contains { $0.id == first } })
        XCTAssertEqual(workspace.sidebarTabs(in: space).map(\.id), [first, second])
        XCTAssertEqual(workspace.sidebarTabs.map(\.id), [first, second, other], "The radar's: every space's")
        workspace.selectTab(first)
        workspace.splitPane(.columns)
        let split = try XCTUnwrap(workspace.current)
        XCTAssertEqual(split.panes.count, 2)
        let rows = workspace.sidebarTabs(in: split)
        XCTAssertTrue(Set(rows.map(\.id)).isSuperset(of: [first, second]))
        let panes = rows.compactMap(\.pane).reduce(into: [UUID]()) { if $0.last != $1 { $0.append($1) } }
        XCTAssertEqual(panes, split.numberedPaneIDs, "A pane's tabs together, panes in reading order")
        XCTAssertTrue(rows.allSatisfy { !$0.window && $0.members.isEmpty })
        XCTAssertEqual(workspace.selectedSidebarTab, split.activeTab?.id)
        let left = try XCTUnwrap(rows.first { $0.pane == split.numberedPaneIDs[0] })
        workspace.selectSidebarTab(left.id)
        XCTAssertEqual(workspace.current?.focusedPane, split.numberedPaneIDs[0])
        XCTAssertEqual(workspace.selectedSidebarTab, left.id)
    }

    /// With one space the sidebar hides only while that space has one tab: it lists the tabs.
    func testSidebarHidesWithOneSpaceOnlyWhileItHasOneTab() throws {
        let controller = AppDelegate()
        controller.settings.values = Preferences()
        let workspace = controller.workspace
        workspace.verticalTabs = true
        workspace.newSpace()
        XCTAssertFalse(controller.sidebarVisible)
        workspace.newTab()
        XCTAssertTrue(controller.sidebarVisible, "Two tabs list in the sidebar")
        workspace.verticalTabs = false
        XCTAssertFalse(controller.sidebarVisible, "With strips, one space hides it")
        workspace.verticalTabs = true
        workspace.closeTab(try XCTUnwrap(workspace.activeTab?.id))
        XCTAssertFalse(controller.sidebarVisible)
        controller.settings.values.hideSingleSpace = false
        XCTAssertTrue(controller.sidebarVisible)
    }

    /// No pane has a strip: the content takes the window's height, and the sidebar names where each pane sits.
    func testPanesHaveNoStripsAndHeadingsNameThem() throws {
        let workspace = Workspace()
        workspace.newSpace()
        workspace.newTab()
        let space = try XCTUnwrap(workspace.current), pane = try XCTUnwrap(space.activePane)
        XCTAssertTrue(PaneView.showsTabs(pane: pane, space: space, verticalTabs: false), "Two tabs: a strip")
        XCTAssertFalse(PaneView.showsTabs(pane: pane, space: space, verticalTabs: true))
        XCTAssertFalse(WindowTabBar.showsTabs(space: space, verticalTabs: true))
        XCTAssertEqual(SpaceTabsList.place(CGRect(x: 0, y: 0, width: 0.5, height: 1)), "Left")
        XCTAssertEqual(SpaceTabsList.place(CGRect(x: 0.5, y: 0, width: 0.5, height: 1)), "Right")
        XCTAssertEqual(SpaceTabsList.place(CGRect(x: 0, y: 0.5, width: 1, height: 0.5)), "Bottom")
        XCTAssertEqual(SpaceTabsList.place(CGRect(x: 0.5, y: 0, width: 0.5, height: 0.5)), "Top right")
        XCTAssertEqual(SpaceTabsList.place(CGRect(x: 0, y: 0, width: 1, height: 1)), "Pane")
    }

    /// A split lists a heading per pane in reading order, each pane's tabs under it, the focused pane marked.
    func testSplitGroupsTabsUnderTheirPanes() throws {
        let workspace = Workspace()
        workspace.verticalTabs = true
        workspace.newSpace()
        workspace.newTab()
        workspace.splitPane(.columns)
        let space = try XCTUnwrap(workspace.current)
        let panes = SpaceTabsList.panes(of: space, tabs: workspace.sidebarTabs(in: space))
        XCTAssertEqual(panes.map(\.id), space.numberedPaneIDs)
        XCTAssertEqual(panes.map { SpaceTabsList.place($0.cell) }, ["Left", "Right"])
        XCTAssertEqual(panes.map(\.focused), space.numberedPaneIDs.map { $0 == space.focusedPane })
        for pane in panes {
            XCTAssertEqual(pane.tabs.map(\.id), space.panes.first { $0.id == pane.id }?.tabs.map(\.id))
        }
        XCTAssertEqual(panes.flatMap(\.tabs).count, space.tabs.count, "Every tab under its pane")
    }

    /// The banner's × hides it for what the agent waits on now (here a refusal Codex reported as the agent's attention,
    /// which nothing in the terminal answers); a new wait of the same tab shows it again.
    func testAttentionBannerDismissesUntilTheAgentWaitsAgain() throws {
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        runtime.workspace = workspace
        workspace.newLocalSpace()
        let waiting = try XCTUnwrap(workspace.activeSurfaceID)
        workspace.newTab()
        let session = runtime.chat.session(for: waiting)
        defer { runtime.chat.close(waiting) }
        session.agentAttention = "This response cannot be shown as this session was not authenticated with a hardware key."
        XCTAssertEqual(controller.attention.banner?.id, waiting)
        controller.attention.dismissBanner(waiting)
        XCTAssertNil(controller.attention.banner, "dismissed")
        session.agentAttention = "Allow the command?"
        XCTAssertEqual(controller.attention.banner?.id, waiting, "a new wait shows again")
        controller.attention.dismissBanner(waiting)
        session.approvals = [PendingApproval(key: "approval", operation: "Run tests?") { _ in }]
        XCTAssertEqual(controller.attention.banner?.id, waiting, "an approval is a new wait too")
    }

    /// The banner under the strip (an agent waiting in another tab) shows that tab on a click and goes, with strips
    /// and with vertical tabs, the waiting tab behind the shown one or in another pane of a split.
    func testAttentionBannerGoesOnceClicked() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        for (vertical, split) in [(false, false), (true, false), (false, true), (true, true)] {
            let runtime = TerminalRuntime.shared
            // The last pass's stop ends its chats and views in a task (after file transfers): this pass's start
            // waits for it, its own tabs and chat made meanwhile would go with it.
            await runtime.shutdown?.value
            let controller = AppDelegate(), workspace = controller.workspace
            controller.settings.values = Preferences()
            controller.settings.values.attentionNotifications = false
            controller.settings.values.verticalTabs = vertical
            workspace.verticalTabs = vertical
            runtime.workspace = workspace
            runtime.start(preferences: controller.settings.values)
            defer { runtime.stop() }
            workspace.onCloseTabs = { runtime.close($0) }
            workspace.newLocalSpace()
            let waiting = try XCTUnwrap(workspace.activeSurfaceID)
            workspace.newTab()
            let shown = try XCTUnwrap(workspace.activeSurfaceID)
            if split {
                workspace.split(.columns)
                XCTAssertEqual(workspace.current?.panes.count, 2)
                XCTAssertEqual(workspace.activeSurfaceID, shown, "the shown tab's pane has focus")
            }
            let pending = runtime.chat.session(for: waiting)
            pending.approvals = [PendingApproval(key: "approval", operation: "Run tests?") { _ in }]
            defer { runtime.chat.close(waiting); runtime.chat.close(shown) }
            XCTAssertEqual(controller.attention.banner?.id, waiting)
            let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 640),
                                    styleMask: [.titled, .resizable], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false; controller.window = window
            window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings,
                                                                  controller: controller))
            window.makeKeyAndOrderFront(nil)
            defer { window.close(); window.contentView = nil }
            var banner = NSRect.zero
            // Clicked once its entrance has settled (the same frame twice): mid-animation, under load, the click missed it.
            try await TestSupport.eventually(diagnostic: "no settled banner, vertical tabs \(vertical), split \(split)") {
                window.contentView?.layoutSubtreeIfNeeded()
                guard let frame = PresentationTestSupport.accessibilityFrames("attention-banner", in: window).first else { return false }
                defer { banner = frame }
                return frame == banner && window.isKeyWindow
            }
            try PresentationTestSupport.click(window, at: NSPoint(x: banner.midX, y: banner.midY))
            try await TestSupport.eventually(diagnostic: "the banner stayed, vertical tabs \(vertical), split \(split): active \(String(describing: workspace.activeSurfaceID)), banner \(String(describing: controller.attention.banner?.id))") {
                window.contentView?.layoutSubtreeIfNeeded()
                return workspace.activeSurfaceID == waiting
                    && PresentationTestSupport.accessibilityFrames("attention-banner", in: window).isEmpty
            }
        }
    }

    /// With the sidebar hidden the top-right pane's layout picker floats beside its mode switch, each its own control,
    /// with nothing drawn around them (the default button bezel showed there).
    func testFloatingLayoutPickerBesideTheSwitch() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        workspace.verticalTabs = true
        runtime.workspace = workspace
        runtime.start(preferences: controller.settings.values)
        defer { runtime.stop() }
        workspace.onCloseTabs = { runtime.close($0) }
        workspace.newLocalSpace()
        for _ in 0..<3 { workspace.newTab() }
        XCTAssertTrue(workspace.applyLayout(.grid))
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 640),
                                styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings,
                                                              controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { window.close(); window.contentView = nil }
        var picker = NSRect.zero
        controller.windowState.sidebarVisibilityOverride = false
        try await TestSupport.eventually { !controller.sidebarVisible }
        try await TestSupport.eventually(diagnostic: "no floating layout picker: \(PresentationTestSupport.accessibilityIdentifiers(in: window))") {
            window.contentView?.layoutSubtreeIfNeeded()
            // The pointer in the top-right pane's corner reveals its switch over the terminal.
            if let root = window.contentView {
                for reveal in PresentationTestSupport.views(of: FloatingSwitchRevealView.self, in: root) {
                    reveal.updatePointer(at: NSPoint(x: reveal.bounds.width - 2, y: 2))
                }
            }
            guard let frame = PresentationTestSupport.accessibilityFrames("layout-picker", in: window).first else { return false }
            picker = frame
            return true
        }
        try await Task.sleep(for: .milliseconds(400))
        let snapshot = try await PresentationTestSupport.capture(window, named: "floating-layout-picker", in: "vertical-tabs")
        // Its frame's corner, outside the circle, is the terminal's dark: no button bezel drawn around it.
        let root = try XCTUnwrap(window.contentView)
        let bitmap = snapshot.bitmap, scale = CGFloat(bitmap.pixelsWide) / root.bounds.width
        let corner = root.convert(NSPoint(x: picker.minX + 1.5, y: picker.maxY - 1.5), from: nil)
        let y = root.isFlipped ? corner.y : root.bounds.height - corner.y
        let color = try XCTUnwrap(bitmap.colorAt(x: Int(corner.x * scale), y: Int(y * scale))?.usingColorSpace(.deviceRGB))
        let brightness = (color.redComponent + color.greenComponent + color.blueComponent) / 3
        XCTAssertLessThan(brightness, 0.12, "a bezel around the layout picker: \(color) at \(picker)")
    }

    /// At the sidebar's rail (mockups/Mac R2) the selected space's tabs are chips in a tray under its disc, in the
    /// column's order: a click shows one, its card past the rail names it with its ⌘ digit; a space with one tab still
    /// has its tray and its "+" (New Tab); a split's chips go under a heading per pane.
    func testRailShowsTheSpacesTabsInATray() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        controller.settings.values.hideSingleSpace = false
        workspace.verticalTabs = true
        runtime.workspace = workspace
        runtime.start(preferences: controller.settings.values)
        defer { runtime.stop(); HostStats.shared.stop() }
        workspace.onCloseTabs = { runtime.close($0) }
        workspace.newLocalSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "api")
        workspace.newTab(); workspace.newTab()
        let api = try XCTUnwrap(workspace.current)
        workspace.newLocalSpace(); workspace.renameSpace(workspace.selectedSpace!, to: "docs")
        let docs = try XCTUnwrap(workspace.current)
        workspace.selectSpace(api.id)
        controller.windowState.sidebarRail = true
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 640),
                                styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings,
                                                              controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil; window.close() }
        let root = try XCTUnwrap(window.contentView)
        let rail = SpaceSidebar.railWidth(AppTypography(contentSize: controller.settings.values.fontSize))
        func chips() -> [ReorderTrackingView] {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).filter {
                if case .tab = $0.configuration.item { return $0.configuration.spaceHover?.rail != nil }
                return false
            }
        }
        func chipIDs() -> [UUID] {
            chips().compactMap { if case .tab(let id) = $0.configuration.item { return id } else { return nil } }
        }
        let tabs = workspace.sidebarTabs(in: workspace.liveSpace(api)).map(\.id)
        XCTAssertEqual(tabs.count, 3)
        try await TestSupport.eventually(diagnostic: "the tray's chips: \(chipIDs()) of \(tabs)") { chipIDs() == tabs }
        let all = chips()
        XCTAssertTrue(all.allSatisfy { $0.convert($0.bounds, to: nil).maxX <= rail + 0.5 }, "Inside the rail")
        try await TestSupport.eventually { workspace.activeTab.map { runtime.views[$0.id]?.surface != nil } == true }
        _ = try await PresentationTestSupport.capture(window, named: "rail-tabs", in: "sidebar-validation")

        // A click on the first chip shows that tab; its card is the rail's, past the rail, with the tab's ⌘ digit.
        let first = all[0]
        try PresentationTestSupport.click(window, at: first.convert(NSPoint(x: first.bounds.midX, y: first.bounds.midY), to: nil))
        try await TestSupport.eventually { workspace.activeTab?.id == tabs[0] }
        XCTAssertEqual(first.configuration.spaceHover?.rail?.shortcut, controller.settings.values.keyGroups.shortcut(\.tabs, "1"))
        first.hover.present(from: first)
        let panel = try XCTUnwrap(first.hover.panel)
        XCTAssertGreaterThanOrEqual(panel.frame.minX, window.convertToScreen(first.convert(first.bounds, to: nil)).maxX)
        _ = try await PresentationTestSupport.capture(window, named: "rail-tabs-card", in: "sidebar-validation")
        first.hover.dismiss()
        // A space's disc: its card names its shortcut and detaches or closes it by its ✕.
        let disc = try XCTUnwrap(PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).first {
            $0.configuration.item == .space(api.id)
        })
        XCTAssertEqual(disc.configuration.spaceHover?.rail?.shortcut, controller.settings.values.keyGroups.shortcut(\.spaces, "1"))
        XCTAssertEqual(disc.configuration.spaceHover?.rail?.closeLabel, "Close space")
        XCTAssertNotNil(disc.configuration.hoverClose)

        // A tab's card takes clicks, and its ✕ closes the tab.
        let last = all[2]
        XCTAssertEqual(last.configuration.spaceHover?.rail?.closeLabel, "Close tab")
        last.hover.present(from: last)
        let lastPanel = try XCTUnwrap(last.hover.panel)
        XCTAssertFalse(lastPanel.ignoresMouseEvents, "A card with a ✕ takes clicks")
        let close = try XCTUnwrap((lastPanel.contentView as? NSHostingView<SpaceHoverCard>)?.rootView.close)
        close()
        XCTAssertNil(last.hover.panel, "The card goes with what it closed")
        try await TestSupport.eventually(diagnostic: "after the ✕: \(chipIDs())") { chipIDs() == Array(tabs.prefix(2)) }

        // A space with one tab: its tray, one chip and New Tab.
        workspace.selectSpace(docs.id)
        let lone = try XCTUnwrap(workspace.liveSpace(docs).tabs.first?.id)
        try await TestSupport.eventually(diagnostic: "docs' tray: \(chipIDs())") { chipIDs() == [lone] }
        let plus = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-rail-new-tab", in: window).first)
        try PresentationTestSupport.click(window, at: NSPoint(x: plus.midX, y: plus.midY))
        try await TestSupport.eventually { workspace.liveSpace(docs).tabs.count == 2 && chipIDs().count == 2 }

        // A split (of its two tabs, one moving into the new pane): a heading per pane over its chips.
        workspace.selectSpace(api.id)
        workspace.split(.columns)
        try await TestSupport.eventually(diagnostic: "\(PresentationTestSupport.accessibilityIdentifiers(in: window))") {
            root.layoutSubtreeIfNeeded()
            return !PresentationTestSupport.accessibilityFrames("sidebar-rail-pane-1", in: window).isEmpty
                && !PresentationTestSupport.accessibilityFrames("sidebar-rail-pane-2", in: window).isEmpty
                && chipIDs().count == 2
        }
        _ = try await PresentationTestSupport.capture(window, named: "rail-tabs-split", in: "sidebar-validation")
    }

    /// The rail tells its tabs apart: the focused one is filled in the accent, well clear of its card, and a split's
    /// focused pane's card is lifted off the other's, in light and dark, on a host's colour and on none.
    func testTheRailsFocusedTabAndPaneStandOut() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        controller.settings.values.spaceOrder = .flat
        workspace.verticalTabs = true
        let host = HostID.authenticated("rail-fixture", uid: 501)
        workspace.hosts.restore([HostRecord(id: host, name: "build", system: HostSystem(os: "Linux", distribution: "debian"),
                                            destinations: ["build"], order: 1, colorName: HostColor.green.rawValue)])
        for _ in 0..<2 {
            workspace.newLocalSpace()
            for _ in 0..<3 { workspace.newTab() }
            workspace.split(.columns)
        }
        workspace.newLocalSpace(); workspace.newTab()
        workspace.spaces[0].hostID = host
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 56, height: 460),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.orderOut(nil); window.contentView = nil }
        for theme in [SidebarTheme.light, .dark] {
            SidebarThemeStore.shared.current = theme
            window.appearance = NSAppearance(named: theme.isDark ? .darkAqua : .aqua)
            for (space, name) in zip(workspace.spaces, ["host-split", "local-split", "local"]) {
                workspace.selectSpace(space.id)
                window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings,
                                                                          controller: controller, rail: true))
                window.orderFront(nil)
                let live = workspace.liveSpace(space)
                let focused = try XCTUnwrap(workspace.selectedSidebarTab)
                var chip = NSRect.zero
                try await TestSupport.eventually(diagnostic: "no chip for \(name)") {
                    // Settled: the same frame twice.
                    let frame = PresentationTestSupport.accessibilityFrames("sidebar-rail-tab-\(focused)", in: window).first ?? .zero
                    defer { chip = frame }
                    return !frame.isEmpty && frame == chip
                }
                try await Task.sleep(for: .milliseconds(250))
                chip = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-rail-tab-\(focused)", in: window).first)
                let snapshot = try await PresentationTestSupport.capture(window, named: "rail-cards-\(name)-\(theme.rawValue)", in: "sidebar-validation")
                let bitmap = snapshot.bitmap, scale = CGFloat(bitmap.pixelsWide) / window.contentView!.bounds.width
                func color(_ x: CGFloat, _ y: CGFloat) throws -> ThemeColor {
                    let c = try XCTUnwrap(bitmap.colorAt(x: Int(x * scale), y: Int((window.contentView!.bounds.height - y) * scale))?.usingColorSpace(.sRGB))
                    return ThemeColor(red: c.redComponent, green: c.greenComponent, blue: c.blueComponent)
                }
                // Inside the chip's corner, clear of its glyph; and in the card's margin beside it.
                let middle = window.contentView!.bounds.midX, side = SpaceSidebar.railDisc(AppTypography(contentSize: 14))
                let fill = try color(middle - side * 0.36, chip.midY), card = try color(middle - side * 0.36 - 5, chip.midY)
                // The layout picker under the tabs, over New Tab, inside the rail.
                let picker = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("layout-picker", in: window).first)
                let plus = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-rail-new-tab", in: window).first)
                XCTAssertLessThan(picker.maxY, chip.minY, name)
                XCTAssertGreaterThanOrEqual(picker.minY, plus.maxY, name)
                XCTAssertTrue(picker.minX >= 0 && picker.maxX <= window.contentView!.bounds.maxX, name)
                XCTAssertGreaterThan(fill.contrast(with: card), 3, "\(name) \(theme): the focused tab on its card")
                if name != "local" {
                    let other = try XCTUnwrap(workspace.sidebarTabs(in: live).first { SpaceTabsList.selection($0, in: live) == .shown })
                    let frame = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("sidebar-rail-tab-\(other.id)", in: window).first)
                    let flat = try color(middle - side * 0.36 - 5, frame.midY)
                    XCTAssertGreaterThan(card.contrast(with: flat), 1.2, "\(name) \(theme): the lifted card and the flat one")
                }
            }
        }
    }
}
