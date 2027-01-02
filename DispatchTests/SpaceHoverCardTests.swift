import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class SpaceHoverCardTests: RecordedCase {
    func testBottomEdgeTabHoverOpensAboveAndStaysAboveOnRefresh() throws {
        try DesktopTestSupport.requireUnlocked()
        let screen = try XCTUnwrap(NSScreen.main).visibleFrame
        let window = NSWindow(contentRect: NSRect(x: screen.midX, y: screen.minY + 12, width: 240, height: 28),
            styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let tab = System.uuid()
        let row = ReorderTrackingView(configuration: LocalReorder(item: .tab(tab), edge: .horizontal,
            spaceHover: .init(remote: false, route: "", backend: "terminal", title: "Bottom tab"),
            accepts: { _ in false }, drop: { _, _ in }))
        window.contentView = row; window.orderFront(nil)
        defer { AppReplay.retire { row.hover.dismiss(); window.close(); window.contentView = nil } }
        row.hover.present(from: row)
        let panel = try XCTUnwrap(row.hover.panel)
        let frame = window.convertToScreen(row.convert(row.bounds, to: nil))
        XCTAssertGreaterThanOrEqual(panel.frame.minY, frame.maxY)
        row.configuration.spaceHover?.activity = "Running tests"
        row.hover.refresh(from: row)
        XCTAssertGreaterThanOrEqual(panel.frame.minY, frame.maxY)
        XCTAssertTrue(screen.contains(panel.frame))
        XCTAssertTrue(panel.ignoresMouseEvents)
    }

    /// The rail's card (mockups/Mac R1) beside its disc: the space's name over its host and folder, and nothing of the
    /// column card's line; it comes sooner than the column's card, the disc saying so little.
    func testRailCardNamesTheSpaceWithItsHostAndFolderBesideTheRail() throws {
        try DesktopTestSupport.requireUnlocked()
        let screen = try XCTUnwrap(NSScreen.main).visibleFrame
        let window = NSWindow(contentRect: NSRect(x: screen.minX + 40, y: screen.midY, width: 52, height: 42),
            styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let host = HostRecord(id: .authenticated("fixture"), name: "build-box", destinations: ["ops@10.0.0.12"], order: 0)
        var details = SpaceHoverDetails(remote: true, route: "ops@10.0.0.12", backend: "tmux", tabs: 3, host: host)
        details.rail = SpaceHoverDetails.Rail(name: "billing", host: host, folder: "srv")
        let row = ReorderTrackingView(configuration: LocalReorder(item: .space(System.uuid()), edge: .vertical,
            spaceHover: details, accepts: { _ in false }, drop: { _, _ in }))
        window.contentView = row; window.orderFront(nil)
        defer { AppReplay.retire { row.hover.dismiss(); window.close(); window.contentView = nil } }
        XCTAssertEqual(details.summary, "billing · build-box · srv")
        row.hover.present(from: row)
        let panel = try XCTUnwrap(row.hover.panel)
        let frame = window.convertToScreen(row.convert(row.bounds, to: nil))
        XCTAssertGreaterThanOrEqual(panel.frame.minX, frame.maxX, "Past the rail, over the content")
        XCTAssertEqual(panel.frame.midY, frame.midY, accuracy: 1)
        let card = try XCTUnwrap(panel.contentView as? NSHostingView<SpaceHoverCard>)
        XCTAssertEqual(card.rootView.details.rail?.name, "billing")
        XCTAssertTrue(panel.ignoresMouseEvents)
        XCTAssertNil(card.rootView.close, "No ✕ without a close action")
        row.hover.dismiss()

        // With a close action the card leads with a ✕ and takes clicks; the ✕ closes the card, then the space.
        var closed = 0
        details.rail = SpaceHoverDetails.Rail(name: "billing", host: host, folder: "srv", shortcut: "⌃2", closeLabel: "Detach space")
        row.configuration.spaceHover = details
        row.configuration.hoverClose = { closed += 1 }
        XCTAssertEqual(details.summary, "billing · build-box · srv", "The shortcut is not read out with the name")
        row.hover.present(from: row)
        let closing = try XCTUnwrap(row.hover.panel)
        XCTAssertFalse(closing.ignoresMouseEvents)
        let close = try XCTUnwrap((closing.contentView as? NSHostingView<SpaceHoverCard>)?.rootView.close)
        close()
        XCTAssertEqual(closed, 1)
        XCTAssertNil(row.hover.panel)
    }

    /// One of a host's several spaces is a letter on the rail: the name's first letter or digit, never two.
    func testRailLetterIsTheNamesFirst() {
        XCTAssertEqual(["api-refactor", "billing", "~/work", "2048", "🚀 launch", "ßeta", "éclair"].map(SpaceRailDisc.letter),
                       ["A", "B", "W", "2", "L", "S", "É"])
        XCTAssertNil(SpaceRailDisc.letter("~"), "Nothing to show: the host's icon stays")
        XCTAssertNil(SpaceRailDisc.letter(""))
    }

    /// The rail's footer is one disc, a gauge with a warning dot while a host is disconnected; it shows every host beside the
    /// rail with its CPU and memory (the disconnected one by its state), and a host's row opens that host's widget.
    func testRailHostsDiscListsEveryHostAndOpensAHostsWidget() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let workspace = controller.workspace
        workspace.newLocalSpace()
        for (name, state) in [("build-box", HostConnectionState.connected), ("homelab", .disconnected)] {
            var remote = Space(name: name, directory: "/tmp")
            let shell = SSHShell(destination: "ops@" + name)
            remote.panes[0].tabs[0].machine = .ssh(shell)
            let terminal = remote.tabs[0].id, generation = System.uuid()
            workspace.hosts.begin(terminal, generation: generation, destination: shell.destination)
            let greeting = SSHGreeting(version: 1, host: name, boot: "test", uid: 501, home: "/tmp", capabilities: [])
            workspace.hosts.update(terminal, generation: generation, destination: shell.destination, greeting: greeting, state: state)
            remote.hostID = .authenticated(name, uid: 501)
            workspace.spaces.append(remote)
        }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 52, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        window.contentView = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings,
                                                                   controller: controller, rail: true))
        window.makeKeyAndOrderFront(nil)
        let root = try XCTUnwrap(window.contentView)
        var anchor: RailHostsAnchorView?
        try await TestSupport.eventually {
            root.layoutSubtreeIfNeeded()
            anchor = PresentationTestSupport.views(of: RailHostsAnchorView.self, in: root).first
            return anchor != nil
        }
        let presenter = try XCTUnwrap(anchor?.presenter)
        defer { AppReplay.retire { presenter.dismiss(); window.orderOut(nil); window.contentView = nil; window.close() } }
        XCTAssertEqual(PresentationTestSupport.accessibilityFrames(label: "Host stats: local and 2 more, 1 disconnected", in: window).count, 1)
        _ = try await PresentationTestSupport.capture(window, named: "rail-hosts-disc", in: "sidebar-validation")
        // A click shows the card at once, beside the rail, and keeps it while the pointer is elsewhere.
        presenter.click()
        let panel = try XCTUnwrap(presenter.panel)
        let disc = window.convertToScreen(try XCTUnwrap(anchor).convert(try XCTUnwrap(anchor).bounds, to: nil))
        XCTAssertGreaterThan(panel.frame.minX, disc.maxX, "Past the rail")
        XCTAssertFalse(panel.ignoresMouseEvents, "Its rows take clicks")
        XCTAssertTrue(presenter.pinned)
        var rows: [NSRect] = []
        try await TestSupport.eventually(diagnostic: "rows \(rows), visible \(panel.isVisible)") {
            panel.contentView?.layoutSubtreeIfNeeded()
            rows = PresentationTestSupport.accessibilityFrames(matching: { $0.hasPrefix("rail-host-") }, in: panel)
            return rows.count == 3
        }
        // This Mac's sampling starts with the card: its first sample fills its meters.
        try await TestSupport.eventually { HostStatisticsStore.shared.snapshot(.local, includingHistory: false).cpu != nil }
        try await Task.sleep(for: .milliseconds(200))
        let text = try await PresentationTestSupport.capture(panel.contentView!, named: "rail-hosts-card", in: "sidebar-validation").text()
        for word in ["local", "build-box", "homelab", "CPU", "MEM", "DISK"] { XCTAssertTrue(text.contains(word), "\(word) in \(text)") }
        // A row's click opens its host's widget from the disc, and the card goes.
        let local = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("rail-host-\(HostID.local.rawValue)", in: panel).first)
        try PresentationTestSupport.click(panel, at: NSPoint(x: local.midX, y: local.midY))
        try await TestSupport.eventually { presenter.panel == nil }
        try await TestSupport.eventually { NSApp.windows.contains { $0.isVisible && String(describing: type(of: $0)).contains("Popover") } }
        presenter.click()
        XCTAssertNotNil(presenter.panel)
        presenter.click()
        XCTAssertNil(presenter.panel, "A second click closes it")
    }

    /// One line: "local · tmux · 3 tabs", "ssh build-box · tmux · 3 tabs" (the host by its name, a login without a host of
    /// its own by its route); never a folder, the space's launch folder least of all.
    func testRouteUsesTheSpacesAccountAndNeverItsLocalSSHLaunchDirectory() async {
        let runtime = TerminalRuntime()
        var space = Space(name: "nightly", directory: System.home.path + "/src/nightly")
        let host = HostRecord(id: .authenticated("fixture"), name: "homelab", destinations: ["wrong@other", "ops@10.0.0.12"], order: 0)
        space.hostID = host.id
        space.panes[0].tabs[0].machine = .ssh(SSHShell(destination: "ops@10.0.0.12"))
        let plain = SpaceHoverDetails.make(space: space, host: host, runtime: runtime)
        XCTAssertEqual(plain.route, "ops@10.0.0.12")
        XCTAssertTrue(plain.remote)
        XCTAssertEqual(plain.line, "ssh homelab · terminal · 1 tab")
        XCTAssertFalse(plain.summary.contains("nightly"))
        for remoteHost in [false, true] {
            var multiplexed = Space(name: "tmux", directory: "/stale/launch/path")
            multiplexed.hostID = remoteHost ? host.id : .local
            if remoteHost { multiplexed.panes[0].tabs[0].machine = .ssh(SSHShell(destination: "ops@10.0.0.12")) }
            multiplexed.structure([multiplexed.panes[0].tabs[0]], selected: 0)
            let details = SpaceHoverDetails.make(space: multiplexed, host: remoteHost ? host : .local, runtime: runtime)
            XCTAssertFalse(details.summary.contains("/stale/launch/path"))
        }
        let local = Space(name: "scratch", directory: System.home.path + "/src")
        XCTAssertEqual(SpaceHoverDetails.make(space: local, host: .local, runtime: runtime).line, "local · terminal · 1 tab")
        // A plain SSH tab in a local space: its login names it.
        let login = SpaceHoverDetails(remote: true, route: "ops@10.0.0.12", backend: "terminal", host: .local)
        XCTAssertEqual(login.line, "ssh ops@10.0.0.12 · terminal")
        // A tab's line has no count; its agent goes under it, and VoiceOver hears its title first.
        let tab = SpaceHoverDetails(remote: true, route: "ops@10.0.0.12", backend: "tmux", title: "Fix the invoice",
                                    activity: "Claude Code · Idle", host: host)
        XCTAssertEqual(tab.line, "ssh homelab · tmux")
        XCTAssertEqual(tab.summary, "Fix the invoice · ssh homelab · tmux · Claude Code · Idle")
    }

    func testFolderNamesAndTheLiveFolder() async throws {
        XCTAssertEqual(SpaceHoverDetails.folderName("/home/ops/src/nightly/", home: "/home/ops"), "nightly")
        XCTAssertEqual(SpaceHoverDetails.folderName("/home/ops", home: "/home/ops/"), "~")
        XCTAssertEqual(SpaceHoverDetails.folderName("/home/ops-other", home: "/home/ops"), "ops-other")
        XCTAssertEqual(SpaceHoverDetails.folderName("/", home: nil), "/")
        XCTAssertNil(SpaceHoverDetails.folderName(" ", home: nil))
        let runtime = TerminalRuntime(), workspace = Workspace()
        runtime.workspace = workspace
        workspace.newLocalSpace()
        let tab = try XCTUnwrap(workspace.spaces.first?.tabs.first)
        workspace.updateTab(tab.id, directory: System.home.path + "/src/ledger")
        try await TestSupport.eventually { SpaceHoverDetails.liveDirectory(tab.id, runtime: runtime)?.path == System.home.path + "/src/ledger" }
        workspace.updateTab(tab.id, directory: System.home.path)
        try await TestSupport.eventually { SpaceHoverDetails.liveDirectory(tab.id, runtime: runtime)?.path == System.home.path }
    }

    func testSpaceHoverCountsTabsTmuxWindowsAndAgentStates() {
        let runtime = TerminalRuntime(), workspace = Workspace()
        workspace.newLocalSpace(); workspace.newTab(); workspace.newTab()
        let tabs = workspace.spaces[0].tabs
        func agents() -> String? { SpaceHoverDetails.make(space: workspace.spaces[0], host: .local, runtime: runtime).agents }
        runtime.chat.session(for: tabs[0].id).active = true
        XCTAssertNil(agents(), "Idle agents don't count")
        runtime.chat.session(for: tabs[2].id).hasNewMessages = true
        XCTAssertEqual(agents(), "1 unread")
        for tab in tabs.prefix(2) { let session = runtime.chat.session(for: tab.id); session.active = true; session.busy = true }
        let native = SpaceHoverDetails.make(space: workspace.spaces[0], host: .local, runtime: runtime)
        XCTAssertEqual(native.tabCount, "3 tabs")
        XCTAssertTrue(native.summary.hasSuffix(" · 3 tabs · 2 agents (1 unread)"), native.summary)
        // One window split into two panes is one tab.
        var window = ContainerTab(id: System.uuid(), node: 1, name: "zsh",
                                   arrangement: PaneArrangement(tab: TerminalTab(directory: "/tmp")))
        window.arrangement.panes.append(Pane(tabs: [TerminalTab(directory: "/tmp")]))
        var tmux = Space(name: "tmux", directory: "/tmp")
        tmux.backend = 1; tmux.containers = [window]
        XCTAssertEqual(tmux.tabs.count, 2)
        XCTAssertEqual(SpaceHoverDetails.make(space: tmux, host: .local, runtime: runtime).tabCount, "1 tab")
        XCTAssertNil(SpaceHoverDetails.make(tab: tmux.tabs[0], host: .local, runtime: runtime).tabCount, "A tab's hover has no count")
    }

    func testTabHoverShowsReportedActivityBelowTabWithoutTakingFocus() async throws {
        try DesktopTestSupport.requireUnlocked()
        // A real tmux pane: the helper names its multiplexer. Flat, because the card's text is read from offscreen
        // captures, which cannot draw Liquid Glass.
        let app = try await TmuxWalkthrough(liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        try await app.attach(); try await app.ready()
        let runtime = app.runtime
        var tab = try XCTUnwrap(app.workspace.activeTab)
        tab.title = "Build logs"
        // The multiplexer's name is the tooltip's, never the sidebar row's text.
        XCTAssertEqual(SpaceHoverDetails.make(space: try XCTUnwrap(app.workspace.current), host: .local, runtime: runtime).backend, "tmux")
        let space = try XCTUnwrap(app.workspace.current)
        let sidebar = try XCTUnwrap(PresentationTestSupport.views(of: ReorderTrackingView.self, in: try XCTUnwrap(app.window.contentView))
            .first { $0.configuration.item == .space(space.id) && !$0.isHiddenOrHasHiddenAncestor })
        try await TestSupport.eventually { sidebar.visibleRect.contains(sidebar.bounds) }
        let visible = try await PresentationTestSupport.capture(sidebar).text()
        XCTAssertFalse(visible.contains("tmux"), "Backend type belongs in the tooltip: \(visible)")
        let session = runtime.chat.session(for: tab.id)
        session.active = true; session.busy = true; session.nativeActivity = "Running tests"
        let details = SpaceHoverDetails.make(tab: tab, host: .local, runtime: runtime)
        XCTAssertEqual(details.title, "Build logs")
        XCTAssertEqual(details.backend, "tmux")
        XCTAssertTrue(details.activity?.contains("Running tests") == true)
        let window = NSWindow(contentRect: NSRect(x: 300, y: 400, width: 280, height: 32),
            styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let row = ReorderTrackingView(configuration: LocalReorder(item: .tab(tab.id), edge: .horizontal,
            spaceHover: details, accepts: { _ in false }, drop: { _, _ in }))
        window.contentView = row; window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { row.hover.dismiss(); window.close(); window.contentView = nil; runtime.chat.close(tab.id) } }
        let key = NSApp.keyWindow
        row.hover.present(from: row)
        let panel = try XCTUnwrap(row.hover.panel)
        XCTAssertTrue(NSApp.keyWindow === key)
        XCTAssertTrue(panel.ignoresMouseEvents)
        let tabFrame = window.convertToScreen(row.convert(row.bounds, to: nil))
        XCTAssertLessThan(panel.frame.maxY, tabFrame.minY)
        let snapshot = try await PresentationTestSupport.capture(panel, named: "tab-hover")
        let text = try snapshot.text()
        XCTAssertFalse(text.contains("Build logs"), "The tab shows its title; the card does not: \(text)")
        XCTAssertTrue(text.contains("local"), text)
        XCTAssertTrue(text.contains("Running tests"), text)
        XCTAssertTrue(text.contains("tmux"), text)
        session.busy = false
        row.configuration.spaceHover = SpaceHoverDetails.make(tab: tab, host: .local, runtime: runtime)
        row.hover.refresh(from: row)
        XCTAssertTrue(row.configuration.spaceHover?.activity?.contains("Idle") == true)
        // Updating AppKit's panel geometry does not synchronously publish its new compositor pixels.
        func rendered(_ accepts: (String) -> Bool) async throws -> String {
            var text = ""
            try await TestSupport.eventually(diagnostic: text) {
                text = try await PresentationTestSupport.capture(panel).text()
                return accepts(text)
            }
            return text
        }
        let idle = try await rendered { $0.contains("Idle") && !$0.contains("Running tests") }
        XCTAssertTrue(idle.contains("Idle"), idle)
        XCTAssertFalse(idle.contains("Running tests"), idle)
        // A session can end while the pointer remains on the same tab. The
        // mounted panel must lose the activity row and reclaim its height.
        let activeHeight = panel.frame.height
        session.active = false
        row.configuration.spaceHover = SpaceHoverDetails.make(tab: tab, host: .local, runtime: runtime)
        row.hover.refresh(from: row)
        XCTAssertLessThan(panel.frame.height, activeHeight)
        let ended = try await rendered { $0.contains("tmux") && !$0.contains("Idle") }
        XCTAssertFalse(ended.contains("Idle"), ended)
        XCTAssertTrue(ended.contains("tmux"), ended)
        session.active = true; session.busy = true
        row.configuration.spaceHover = SpaceHoverDetails.make(tab: tab, host: .local, runtime: runtime)
        row.hover.refresh(from: row)
        XCTAssertEqual(panel.frame.height, activeHeight, accuracy: 0.5)
        let working = try await rendered { $0.contains("Running tests") }
        XCTAssertTrue(working.contains("Running tests"))
        XCTAssertTrue(NSApp.keyWindow === key)
        row.configuration.spaceHover = .init(remote: true, route: "ops@example.net", backend: "tmux",
            title: "Remote workspace", activity: "Claude Code · Idle")
        row.configuration.hoverFontSize = 18
        row.hover.refresh(from: row)
        XCTAssertTrue(row.hover.panel === panel)
        let changed = try await rendered { $0.contains("ops@example.net") }
        XCTAssertFalse(changed.contains("Remote workspace"), changed)
        XCTAssertTrue(changed.contains("ops@example.net"), changed)
        XCTAssertTrue(changed.contains("tmux"), changed)
        XCTAssertTrue(changed.contains("Idle"), changed)
        XCTAssertFalse(changed.contains("Running tests"), changed)
        XCTAssertTrue(try XCTUnwrap(window.screen).visibleFrame.contains(panel.frame))
        XCTAssertTrue(NSApp.keyWindow === key)
        row.mouseExited(with: try PresentationTestSupport.mouseEvent(.mouseMoved, in: window, at: .zero))
        XCTAssertNil(row.hover.panel)
    }

    func testHoverPanelPreservesFocusAndDismissesBeforeSelecting() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 264, height: 80),
                              styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        var selections = 0
        let details = SpaceHoverDetails(remote: true, route: "ops@10.0.0.12", backend: "tmux", tabs: 3)
        let row = ReorderTrackingView(configuration: LocalReorder(item: .space(System.uuid()), edge: .vertical,
            spaceHover: details, select: { selections += 1 }, accepts: { _ in false }, drop: { _, _ in }))
        window.contentView = row
        window.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true)
        defer { AppReplay.retire { row.hover.dismiss(); window.close(); window.contentView = nil } }
        let point = NSPoint(x: 80, y: 40)
        // Exercise presentation directly: the hover timer requires foreground
        // activation, which macOS may withhold from a background test runner.
        let previousKey = NSApp.keyWindow
        row.hover.present(from: row)
        let panel = try XCTUnwrap(row.hover.panel)
        XCTAssertTrue(NSApp.keyWindow === previousKey)
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertTrue(panel.ignoresMouseEvents)
        XCTAssertTrue(panel.parent === window)
        XCTAssertGreaterThan(panel.frame.minX, window.frame.maxX)
        XCTAssertLessThan(panel.frame.height, 45)
        let snapshot = try await PresentationTestSupport.capture(panel, named: "space-hover-1p")
        for label in ["ssh", "ops", "10.0.0.12", "tmux", "3 tabs"] {
            try PresentationTestSupport.assertText(label, in: snapshot, rendered: panel.contentView)
        }
        let down = try PresentationTestSupport.mouseEvent(.leftMouseDown, in: window, at: point)
        var events = [try PresentationTestSupport.mouseEvent(.leftMouseUp, in: window, at: point)]
        row.trackMouse(with: down) { events.isEmpty ? nil : events.removeFirst() }
        XCTAssertNil(row.hover.panel)
        XCTAssertEqual(selections, 1)
        // A synthetic exit alone leaves the physical pointer in the row, so
        // AppKit can immediately send another entered event and reopen it.
        let pointer = NSEvent.mouseLocation
        let desktop = try XCTUnwrap(NSScreen.screens.first).frame
        defer { AppReplay.retire { CGWarpMouseCursorPosition(CGPoint(x: pointer.x, y: desktop.maxY - pointer.y)) } }
        XCTAssertEqual(CGWarpMouseCursorPosition(CGPoint(x: window.frame.maxX + 20,
            y: desktop.maxY - window.frame.midY)), .success)
        row.hover.schedule(from: row)
        row.mouseExited(with: try PresentationTestSupport.mouseEvent(.mouseMoved, in: window, at: point))
        try await Task.sleep(for: .milliseconds(500))
        XCTAssertNil(row.hover.panel)
    }
}
