import AppKit
import DispatchCore
import SwiftUI
import XCTest
@testable import DispatchApp

/// Moving through the sidebar with the keyboard (`SidebarKeyboard`), and what VoiceOver reads of it.
@MainActor
final class SidebarKeyboardTests: RecordedCase {
    private func key(_ name: String, in window: NSWindow, _ modifiers: NSEvent.ModifierFlags = []) -> NSEvent {
        let keys: [String: (UInt16, String)] = ["up": (126, "\u{F700}"), "down": (125, "\u{F701}"), "left": (123, "\u{F702}"),
                                                "right": (124, "\u{F703}"), "home": (115, "\u{F729}"), "end": (119, "\u{F72B}"),
                                                "return": (36, "\r"), "esc": (53, "\u{1B}"), "s": (1, "s")]
        let (code, text) = keys[name]!
        return TerminalTestSupport.keyEvent(code, text, in: window, modifiers: modifiers)
    }

    func testTheKeyboardMovesThroughTheSidebar() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let restore = TestSupport.preserveRuntime()
        defer { restore() }
        let runtime = TerminalRuntime.shared
        let controller = AppDelegate(), workspace = controller.workspace
        controller.settings.values = Preferences()
        controller.settings.values.verticalTabs = true
        runtime.workspace = workspace
        runtime.start(preferences: controller.settings.values)
        workspace.verticalTabs = true
        defer { runtime.stop(); HostStats.shared.stop() }
        workspace.onCloseTabs = { runtime.close($0) }
        for (name, tabs) in [("api", 2), ("docs", 2), ("website", 1)] {
            workspace.newLocalSpace()
            workspace.renameSpace(try XCTUnwrap(workspace.selectedSpace), to: name)
            for _ in 1..<tabs { workspace.newTab() }
        }
        let spaces = workspace.spaces.map(\.id)
        func tabs(_ index: Int) -> [UUID] { workspace.sidebarTabs(in: workspace.liveSpace(workspace.spaces[index])).map(\.id) }
        workspace.selectSpace(spaces[0])
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 640),
                                styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false; controller.window = window
        controller.buildMenus()
        window.contentView = NSHostingView(rootView: MainView(workspace: workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true)
        defer { window.orderOut(nil); window.contentView = nil; window.close() }
        let keyboard = controller.windowState.sidebarKeyboard
        func terminal() -> Bool { workspace.activeTab.flatMap { runtime.views[$0.id] }.map { window.firstResponder === $0 } == true }
        func press(_ name: String, _ modifiers: NSEvent.ModifierFlags = []) { window.sendEvent(key(name, in: window, modifiers)) }
        try await TestSupport.eventually(diagnostic: "the terminal has the keyboard") { NSApp.isActive && window.isKeyWindow && terminal() }

        // ⌥⌘S: the ring on the shown tab. It moves over spaces and the open one's tabs, opening nothing.
        let shown = try XCTUnwrap(workspace.activeTab?.id)
        XCTAssertTrue(NSApp.mainMenu!.performKeyEquivalent(with: key("s", in: window, [.command, .option])))
        try await TestSupport.eventually(diagnostic: "\(String(describing: keyboard.cursor))") { keyboard.cursor == shown }
        XCTAssertTrue(window.firstResponder is SidebarKeyView)
        press("home"); XCTAssertEqual(keyboard.cursor, spaces[0])
        press("up"); XCTAssertEqual(keyboard.cursor, spaces[0], "The first row is the end")
        let rows = [spaces[0]] + tabs(0) + [spaces[1], spaces[2]]
        for row in rows.dropFirst() { press("down"); XCTAssertEqual(keyboard.cursor, row) }
        press("down"); XCTAssertEqual(keyboard.cursor, spaces[2], "So is the last")
        XCTAssertEqual(workspace.activeTab?.id, shown, "Passing a row opens nothing")
        runtime.focusActive()
        XCTAssertTrue(window.firstResponder is SidebarKeyView, "A late focus request does not take the keyboard")
        press("up")
        try await Task.sleep(for: .milliseconds(200))
        _ = try await PresentationTestSupport.capture(window, named: "sidebar-keyboard", in: "sidebar-validation")

        // → opens a space's tabs and stays, though its chat's composer asks for the keyboard; ← goes to a tab's space.
        let chat = runtime.chat.session(for: try XCTUnwrap(workspace.spaces[1].activeTab?.id))
        chat.active = true; chat.showChat = true
        press("right")
        try await TestSupport.eventually { workspace.selectedSpace == spaces[1] && keyboard.tabs?.space == spaces[1] }
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertTrue(window.firstResponder is SidebarKeyView, "\(String(describing: window.firstResponder))")
        XCTAssertEqual(keyboard.cursor, spaces[1])
        press("down"); press("down"); XCTAssertEqual(keyboard.cursor, tabs(1)[1])
        press("left"); XCTAssertEqual(keyboard.cursor, spaces[1])
        chat.showChat = false

        // Return opens the row and hands it the keyboard.
        press("end"); XCTAssertEqual(keyboard.cursor, spaces[2])
        press("return")
        try await TestSupport.eventually { workspace.selectedSpace == spaces[2] && keyboard.cursor == nil && terminal() }

        // ↓ in the search goes to what it found; Esc changes nothing and closes it.
        let root = try XCTUnwrap(window.contentView)
        let field = try await PresentationTestSupport.openSpaceSearch(controller, in: root)
        try await TestSupport.eventually { field.currentEditor() != nil && window.firstResponder === field.currentEditor() }
        field.stringValue = "docs"
        NotificationCenter.default.post(name: NSControl.textDidChangeNotification, object: field)
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("space-\(spaces[0])", in: window).isEmpty }
        press("down")
        try await TestSupport.eventually(diagnostic: "\(String(describing: keyboard.cursor))") { keyboard.cursor == spaces[1] }
        press("esc")
        try await TestSupport.eventually(diagnostic: "\(String(describing: window.firstResponder))") { keyboard.cursor == nil && terminal() }
        XCTAssertEqual(workspace.selectedSpace, spaces[2])
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("space-\(spaces[0])", in: window).isEmpty }

        // A hidden sidebar opens for it; the same keys give the keyboard back.
        controller.windowState.sidebarVisibilityOverride = false
        try await TestSupport.eventually { PresentationTestSupport.accessibilityFrames("space-\(spaces[0])", in: window).isEmpty }
        controller.focusSidebar()
        try await TestSupport.eventually { controller.sidebarVisible && window.firstResponder is SidebarKeyView && keyboard.cursor != nil }
        controller.focusSidebar()
        try await TestSupport.eventually { keyboard.cursor == nil && terminal() }

        // VoiceOver: the shown space and tab are selected, the others not; the host is a heading, by its name.
        var selected: [String: Bool] = [:], headings: [String] = []
        PresentationTestSupport.eachAccessibilityElement(in: window) { element in
            if let id = element.accessibilityIdentifier?(), id.hasPrefix("space-") || id.hasPrefix("sidebar-tab-") {
                selected[id] = selected[id] == true || element.isAccessibilitySelected?() == true
            }
            if element.accessibilityRole?()?.rawValue == "AXHeading" { headings.append(element.accessibilityLabel?() ?? "") }
        }
        XCTAssertEqual(selected["space-\(spaces[2])"], true, "\(selected)")
        XCTAssertEqual(selected["space-\(spaces[0])"], false)
        XCTAssertEqual(selected["sidebar-tab-\(try XCTUnwrap(workspace.activeTab?.id))"], true)
        XCTAssertTrue(headings.contains { $0.contains("Local") }, "\(headings)")
    }
}
