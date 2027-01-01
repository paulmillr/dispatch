import DispatchCore
import Foundation
import XCTest
@testable import DispatchMobile

/// The shared Foundation sources behave on iOS as on the Mac.
final class SharedModelTests: RecordedCase {
    /// Needs you, then working, then an unseen result (docs/ios.md, Agents).
    func testPaneUrgencyPrecedence() {
        XCTAssertEqual(PaneUrgency(waiting: true, working: true, unread: true), .waiting)
        XCTAssertEqual(PaneUrgency(waiting: false, working: true, unread: true), .running)
        XCTAssertEqual(PaneUrgency(waiting: false, working: false, unread: true), .unread)
        XCTAssertEqual(PaneUrgency(waiting: false, working: false, unread: false), .idle)
    }

    /// A machine keeps its tint across logins and app runs: the seed comes from the machine part of its identity.
    func testHostTintIsStablePerMachine() {
        let first = HostTint(hostID: "machine-identity:501"), second = HostTint(hostID: "machine-identity:502")
        XCTAssertEqual(first.seed, second.seed)
        XCTAssertEqual(first.machine, second.machine)
        XCTAssertNotEqual(HostTint(hostID: "other-machine").machine, first.machine)
        XCTAssertEqual(first.machine.count, 32)
    }

    func testTabNamingRules() {
        XCTAssertEqual(TabNaming.shown("dispatch-helper", agent: "claude"), "claude")
        XCTAssertEqual(TabNaming.shown("/usr/local/bin/dispatch-helper", agent: "codex"), "codex")
        XCTAssertEqual(TabNaming.shown("⚑ 1 needs you · Antigravity CLI · Harbour plans", agent: nil), "Harbour plans")
        XCTAssertEqual(TabNaming.shown("Antigravity CLI", agent: "agy"), "Antigravity CLI", "no conversation named yet")
        for title in ["Harbour plans - grok", "⠹ - Compacting - Harbour plans - grok"] {
            XCTAssertEqual(TabNaming.shown(title, agent: "grok"), "Harbour plans", title)
        }
        XCTAssertEqual(TabNaming.shown("Ports - and harbours - grok", agent: "grok"), "Ports - and harbours")
        XCTAssertEqual(TabNaming.shown("grok", agent: "grok"), "grok", "no conversation named yet")
        XCTAssertEqual(["grok", "grok-macos-aarch64", "agent-host-2.0.3", "Harbour plans - grok", "ngrok http 80"].map { TabNaming.agent(named: [$0]) },
                       ["grok", "grok", "grok", "grok", "agent"])
        XCTAssertFalse(TabNaming.named("claude", renamed: true, agent: "claude"))
        XCTAssertTrue(TabNaming.named("deploy", renamed: true, agent: "claude"))
        XCTAssertEqual(TabNaming.paneLabel("~/src/app", folder: "app", directory: "/srv/app", tab: "1", agent: nil), "app")
        XCTAssertEqual(TabNaming.paneLabel("npm test", folder: "app", directory: "/srv/app", tab: "1", agent: nil), "npm test")
        XCTAssertEqual(TabNaming.agent(named: [nil, "✳ Claude Code"]), "claude")
        XCTAssertTrue(TabNaming.titleNamesDirectory("~/src/app", "/srv/app"))
    }

    func testEditToolBecomesAUnifiedDiff() {
        let input = #"{"file_path":"/work/a.swift","old_string":"let a = 1","new_string":"let a = 2"}"#
        let item = ChatItem(id: "tool", kind: .tool, text: input, title: "Edit")
        let documents = ToolDocument.parse(item)
        XCTAssertEqual(documents.map(\.path), ["/work/a.swift"])
        XCTAssertEqual(documents.first?.diff.components(separatedBy: "\n").filter { $0.hasPrefix("-") || $0.hasPrefix("+") },
                       ["-let a = 1", "+let a = 2"])
    }
}
