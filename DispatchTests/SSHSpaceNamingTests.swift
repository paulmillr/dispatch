import AppKit
import XCTest
@testable import DispatchApp

@MainActor
final class SSHSpaceNamingTests: RecordedCase {
    func testCommandNUsesDefaultFolderNameBeforeTheRemoteShellReportsItsDirectory() async throws {
        let app = try await TmuxWalkthrough(autoClose: true, server: false)
        defer { await AppReplay.retire { _ = await app.close() } }
        let server = try await SSHTestServer()
        defer { await AppReplay.retire { await server.stop() } }
        let source = try XCTUnwrap(app.workspace.activeSurfaceID)
        _ = try await app.login(server, surface: source)
        try await app.wait { app.workspace.hosts.terminals[source]?.state == .connected }
        let host = try XCTUnwrap(app.workspace.current?.hostID)
        XCTAssertNotEqual(host, .local)
        app.workspace.defaultDirectory = System.home.appendingPathComponent("naming-default").path
        let previousSpace = app.workspace.selectedSpace
        let previousMenu = NSApp.mainMenu
        let previousServices = NSApp.servicesMenu
        defer { NSApp.mainMenu = previousMenu; NSApp.servicesMenu = previousServices }
        app.controller.buildMenus()
        let shortcut = TerminalTestSupport.keyEvent(45, "n", in: app.window, modifiers: .command)
        XCTAssertTrue(try XCTUnwrap(NSApp.mainMenu).performKeyEquivalent(with: shortcut))
        let created = try XCTUnwrap(app.workspace.selectedSpace)
        XCTAssertNotEqual(created, previousSpace)
        let tab = try XCTUnwrap(app.workspace.activeTab)
        try await app.wait { app.workspace.hosts.terminals[tab.id]?.state == .connected }
        XCTAssertEqual(app.workspace.current?.hostID, host)
        XCTAssertEqual(app.workspace.current?.name, "naming-default")
        XCTAssertEqual(app.workspace.activeTab?.directory, "", "The naming fallback is not a remote CWD")
    }
}
