import AppKit
import DispatchCore
import DispatchWire
import SwiftUI
@_spi(Test) import Term
import XCTest
@testable import DispatchApp

@MainActor
final class AttentionTests: RecordedCase {
    func testDisabledHostDetectionUsesOrdinarySSHWithoutChangingSavedGrant() async throws {
        let runtime = TerminalRuntime.shared
        let preferences = runtime.preferences
        runtime.preferences.enableHostDetection = false
        defer { AppReplay.retire { runtime.preferences = preferences } }
        let scope = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "attention-test", configuration: "hostname attention-test\nuser test\n"))
        let coordinator = SSHCoordinator()
        let saved = coordinator.permissions.remembered(scope)
        let ask = Api.PermissionRequest(scope: .init(executable: scope.executable, destination: scope.destination,
                                                     account: scope.account, configurationFingerprint: scope.configurationFingerprint))
        let decision = await coordinator.consent(ask)
        XCTAssertEqual(decision.capabilities, [])
        XCTAssertEqual(coordinator.permissions.remembered(scope), saved)
    }

    func testFullFeaturesPolicyAnswersNewHostsWithoutTheSheet() async throws {
        let runtime = TerminalRuntime.shared
        let preferences = runtime.preferences
        runtime.preferences.newHostPolicy = .full
        defer { AppReplay.retire { runtime.preferences = preferences } }
        let scope = try XCTUnwrap(HostIntegrationScope(executable: "/usr/bin/ssh", destination: "full-\(System.uuid().uuidString)",
                                                     configuration: "hostname full-policy\nuser test\n"))
        let coordinator = SSHCoordinator()
        defer { AppReplay.retire { coordinator.permissions.reset(scope) } }
        coordinator.presentIntegrationConsent = { _, _ in XCTFail("Full features must not show the sheet"); return nil }
        let ask = Api.PermissionRequest(scope: .init(executable: scope.executable, destination: scope.destination,
                                                     account: scope.account, configurationFingerprint: scope.configurationFingerprint))
        let decision = await coordinator.consent(ask)
        let expected = SSHCoordinator.fullFeatures.grant
        XCTAssertEqual(decision.capabilities, expected.capabilities.sorted())
        XCTAssertEqual(coordinator.permissions.remembered(scope), expected)
        XCTAssertEqual(coordinator.permissions.agentHooks(scope), [.codex: true, .claude: true, .pi: true, .agy: true, .grok: true])
    }

    func testPreferencesMigrateAndRoundTrip() throws {
        let old = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8))
        XCTAssertTrue(old.attentionNotifications, "Notifications are on by default")
        XCTAssertTrue(old.attentionDockBadge)
        XCTAssertTrue(old.attentionSound)
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: Data(#"{"fontFamily":"Hack"}"#.utf8)).fontFamily, TerminalFontScale.lowercaseHeight("Hack") == nil ? "Menlo" : "Hack")
        XCTAssertFalse(old.shipsBell, "Nautical's bell is off until chosen")
        XCTAssertTrue(old.enableHostDetection)
        XCTAssertTrue(old.allowClipboardWrites, "Programs can copy by default")
        XCTAssertFalse(old.autoApproveUnsafePastes)
        XCTAssertEqual(old.newHostPolicy, .ask, "Existing settings keep asking")
        let plain = try JSONDecoder().decode(Preferences.self, from: Data(#"{"enableHostDetection":false}"#.utf8))
        XCTAssertEqual(plain.newHostPolicy, .plain, "The old SSH helper switch off means Plain SSH")
        for policy in NewHostPolicy.allCases {
            var preferences = old; preferences.newHostPolicy = policy
            XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences)).newHostPolicy, policy)
        }
        var updated = old
        updated.attentionNotifications = true
        updated.attentionDockBadge = false
        updated.attentionSound = false
        updated.shipsBell = true
        updated.enableHostDetection = false
        updated.allowClipboardWrites = false
        updated.autoApproveUnsafePastes = true
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(updated)), updated)
    }

    func testAttentionNavigationAndDeduplicationPreserveApprovals() async throws {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        let previousWorkspace = runtime.workspace
        controller.settings.values = Preferences()
        // Navigation and the Dock badge only: no macOS notification permission prompt.
        controller.settings.values.attentionNotifications = false
        runtime.workspace = controller.workspace
        controller.workspace.newLocalSpace()
        let waiting = controller.workspace.activeSurfaceID!
        controller.workspace.updateTab(waiting, customTitle: "billing")
        controller.workspace.newTab()
        let unread = controller.workspace.activeSurfaceID!
        let pending = runtime.chat.session(for: waiting), done = runtime.chat.session(for: unread)
        pending.approvals = [PendingApproval(key: "approval", operation: "Run tests?") { _ in }]
        done.active = true
        done.insert(ChatItem(id: "response", kind: .assistant, text: "Done."), turnID: "turn")
        done.turns[0].ended = .now
        done.hasNewMessages = true
        let attention = controller.attention
        defer { AppReplay.retire {
            attention.stop()
            runtime.chat.close(waiting); runtime.chat.close(unread)
            runtime.workspace = previousWorkspace
        } }
        XCTAssertEqual(attention.waitingCount, 1)
        XCTAssertEqual(attention.unreadCount, 1)
        XCTAssertEqual(attention.banner?.id, waiting)
        XCTAssertEqual(attention.transitions(attention.entries).count, 2)
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        pending.approvals = [PendingApproval(key: "another", operation: "Run build?") { _ in }]
        XCTAssertEqual(attention.transitions(attention.entries).map(\.id), [waiting])
        attention.navigate(1)
        XCTAssertEqual(controller.workspace.activeSurfaceID, waiting)
        XCTAssertTrue(pending.approvals[0].pending, "Navigation must not decide an approval")
        attention.navigate(-1)
        XCTAssertEqual(controller.workspace.activeSurfaceID, unread, "Attention navigation includes completed responses")
        XCTAssertFalse(done.hasNewMessages, "Navigating to a response reveals and marks it read")
        controller.workspace.selectSurface(unread)
        XCTAssertEqual(controller.workspace.activeSurfaceID, unread)
        XCTAssertEqual(attention.unreadCount, 0)
        attention.start()
        XCTAssertEqual(NSApp.dockTile.badgeLabel, "1")
        controller.settings.values.attentionDockBadge = false
        try await TestSupport.eventually { NSApp.dockTile.badgeLabel == nil }
        controller.settings.values.attentionDockBadge = true
        try await TestSupport.eventually { NSApp.dockTile.badgeLabel == "1" }
        pending.approvals = []
        try await TestSupport.eventually { NSApp.dockTile.badgeLabel == nil }
        XCTAssertTrue(attention.entries.isEmpty)
        done.hasNewMessages = true
        XCTAssertEqual(attention.readyResponses.count, 1)
        attention.navigate(1)
        XCTAssertEqual(controller.workspace.activeSurfaceID, unread)
        XCTAssertEqual(attention.waitingCount, 0)
        XCTAssertTrue(attention.readyResponses.isEmpty)
        XCTAssertNil(attention.banner)
    }

    /// Mute quiets a space's results and work, never an approval; Mark as Read clears its unread marks alone.
    func testAMutedSpaceKeepsOnlyWhatWaitsForTheUserAndMarkAsReadClearsResults() throws {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared, workspace = controller.workspace
        workspace.newLocalSpace()
        let id = try XCTUnwrap(workspace.activeSurfaceID), space = try XCTUnwrap(workspace.selectedSpace)
        let session = runtime.chat.session(for: id), attention = controller.attention
        defer { AppReplay.retire { runtime.chat.close(id); runtime.programs.close(id) } }
        func finish(_ turn: String) throws {
            session.insert(ChatItem(id: "response-" + turn, kind: .assistant, text: "Done."), turnID: turn)
            session.turns[try XCTUnwrap(session.turns.firstIndex { $0.id == turn })].ended = .now
            session.hasNewMessages = true
        }
        session.active = true
        workspace.setMuted(true, space: space)
        XCTAssertEqual(workspace.current?.muted, true)

        // Working, then done: no mark on the space, no alert.
        session.busy = true
        XCTAssertTrue(AgentActivity(tabIDs: [id]).working)
        XCTAssertFalse(AgentActivity(tabIDs: [id], muted: true).working)
        session.busy = false
        try finish("first")
        XCTAssertNil(AgentActivity(tabIDs: [id], muted: true).label)
        XCTAssertTrue(attention.entries.isEmpty)
        XCTAssertFalse(attention.navigable)
        XCTAssertTrue(attention.transitions(attention.rows).isEmpty)

        // An approval still shows and alerts.
        session.approvals = [PendingApproval(key: "approval", operation: "Run tests?") { _ in }]
        XCTAssertTrue(AgentActivity(tabIDs: [id], muted: true).blocked)
        XCTAssertEqual(attention.waitingCount, 1)
        XCTAssertEqual(attention.transitions(attention.rows).map(\.id), [id])

        // Read: the result, the program's report and the bell; the approval stays.
        runtime.programs.update(id, [ProgramStatus(state: .error, app: "make", serial: 1)])
        runtime.programs.ring(id)
        XCTAssertTrue(runtime.unread([id]))
        runtime.markRead([id])
        XCTAssertFalse(runtime.unread([id]))
        XCTAssertFalse(session.hasNewMessages)
        XCTAssertTrue(session.approvals[0].pending)
        session.approvals = []

        // Unmuted, what finished meanwhile is marked again, without an alert; the next result has one.
        try finish("second")
        XCTAssertTrue(attention.transitions(attention.rows).isEmpty)
        workspace.setMuted(false, space: space)
        XCTAssertEqual(attention.unreadCount, 1)
        XCTAssertTrue(attention.transitions(attention.rows).isEmpty, "Unmuting is no event")
        try finish("third")
        XCTAssertEqual(attention.transitions(attention.rows).map(\.id), [id])
    }

    func testCompletionAlertsRequireAnEndedResponseAndDoNotRepeatAfterActivityChanges() {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        controller.workspace.newLocalSpace()
        let id = controller.workspace.activeSurfaceID!
        let session = runtime.chat.session(for: id), attention = controller.attention
        defer { AppReplay.retire { runtime.chat.close(id) } }
        session.active = true
        session.activeTurnID = "first"
        session.insert(ChatItem(id: "tool", kind: .tool, text: "Checking files", completed: true), turnID: "first")
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "Tool output while apparently idle is not a finished response")
        session.insert(ChatItem(id: "progress", kind: .assistant, text: "I am checking the files."), turnID: "first")
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "Progress messages do not finish a turn")
        session.busy = true
        session.insert(ChatItem(id: "response", kind: .assistant, text: "The change is complete."), turnID: "first")
        session.turns[0].ended = .now
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "A stop hook may arrive before live activity ends")
        session.busy = false
        XCTAssertEqual(attention.transitions(attention.entries).map(\.id), [id])
        session.busy = true
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        session.busy = false
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "An activity gap must not repeat the same completion")
        session.approvals = [PendingApproval(key: "approval", operation: "Continue?") { _ in }]
        XCTAssertEqual(attention.transitions(attention.entries).map(\.id), [id])
        session.approvals = []
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "Resolving an approval must not replay an old completion")
        session.activeTurnID = "second"
        session.insert(ChatItem(id: "next", kind: .assistant, text: "The next response."), turnID: "second")
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        session.turns[1].ended = .now
        XCTAssertEqual(attention.transitions(attention.entries).map(\.id), [id], "A new completed response still alerts")
    }

    func testCompletionAlertsWaitForReliableActivityAndDoNotTreatInterruptedToolsAsResponses() {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        controller.workspace.newLocalSpace()
        let id = controller.workspace.activeSurfaceID!
        let session = runtime.chat.session(for: id), attention = controller.attention
        defer { AppReplay.retire { runtime.chat.close(id) } }
        session.insert(ChatItem(id: "response", kind: .assistant, text: "A response."), turnID: "turn")
        session.turns[0].ended = .now
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "Disconnecting does not mean the response completed")
        session.active = true
        session.loadingHistory = true
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        session.loadingHistory = false
        session.awaitingPromptAck = true
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        session.awaitingPromptAck = false
        session.discoveryBlocked = true
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty)
        session.discoveryBlocked = false
        session.insert(ChatItem(id: "interrupted-tool", kind: .tool, text: "Still running"), turnID: "turn")
        XCTAssertTrue(attention.transitions(attention.entries).isEmpty, "An ended or aborted turn with tool output is not a completed response")
        session.insert(ChatItem(id: "final", kind: .assistant, text: "Final response."), turnID: "turn")
        XCTAssertEqual(attention.transitions(attention.entries).map(\.id), [id])
    }

    func testNotificationPreviewsStripMarkdownAndBoundLongUnicodeText() {
        XCTAssertEqual(AttentionCoordinator.preview("## Fixed\n\n**Duplicate processing** is fixed. All `12` tests pass.\n\n[Details](https://example.com)."),
                       "Fixed Duplicate processing is fixed. All 12 tests pass. Details.")
        XCTAssertEqual(AttentionCoordinator.preview("- [x] Tested\n> Ready\n\n```sh\nnpm test\n```\n---"), "Tested Ready npm test")
        // The bound counts scalars (a pathological character can't stretch it): 159 hold 39 of these four-scalar emoji,
        // whole, their joiners kept as emoji rather than marked as hidden controls.
        let preview = AttentionCoordinator.preview(String(repeating: "👩🏽‍💻", count: 200))
        XCTAssertEqual(preview, String(repeating: "👩🏽‍💻", count: 39) + "…")
    }

    func testNotificationsPreviewResponsesAndQuestionsAndReplaceTheSamePane() throws {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        controller.workspace.newLocalSpace()
        let id = controller.workspace.activeSurfaceID!
        controller.workspace.updateTab(id, customTitle: "billing")
        let session = runtime.chat.session(for: id), attention = controller.attention
        defer { AppReplay.retire { runtime.chat.close(id) } }
        session.active = true; session.sessionID = "notification-preview"
        session.insert(ChatItem(id: "response", kind: .assistant, text: "Fixed **duplicate webhook processing**. All `12` tests pass."), turnID: "turn")
        session.turns[0].ended = .now
        let entry = try XCTUnwrap(attention.entries.first)
        let response = try XCTUnwrap(attention.notificationRequest(for: entry))
        XCTAssertEqual(response.content.title, "billing", "the tab, whole")
        XCTAssertEqual(entry.place, controller.workspace.current?.name, "a local tab's place is its space alone")
        XCTAssertEqual(response.content.subtitle, "Done · " + entry.place)
        XCTAssertEqual(response.content.body, "Fixed duplicate webhook processing. All 12 tests pass.")
        XCTAssertEqual(response.content.userInfo["row"] as? String, session.transcriptRows.first?.id)
        session.busy = true
        XCTAssertNil(attention.notificationRequest(for: entry), "Resuming work invalidates the previous alert")
        session.approvals = [PendingApproval(key: "permission", operation: "Run `npm test` to verify the webhook changes?", turnID: "turn") { _ in }]
        let permission = try XCTUnwrap(attention.notificationRequest(for: XCTUnwrap(attention.entries.first)))
        XCTAssertEqual(permission.identifier, response.identifier)
        XCTAssertEqual(permission.content.threadIdentifier, response.content.threadIdentifier)
        XCTAssertEqual(permission.content.title, "billing")
        XCTAssertEqual(permission.content.subtitle, "Permission needed · " + entry.place)
        XCTAssertEqual(permission.content.body, "Run npm test to verify the webhook changes?")
        let questions = ClaudeQuestions.choices([("Which **environment** should I use?", ["Staging", "Production"])])
        session.approvals = [PendingApproval(key: "question", operation: "AskUserQuestion", turnID: "turn", questions: questions) { _ in }]
        let questionEntry = try XCTUnwrap(attention.entries.first)
        let question = try XCTUnwrap(attention.notificationRequest(for: questionEntry))
        XCTAssertEqual(question.identifier, response.identifier)
        XCTAssertEqual(question.content.title, "billing")
        XCTAssertEqual(question.content.subtitle, "Question for you · " + questionEntry.place)
        XCTAssertEqual(question.content.body, "Which environment should I use?")
        XCTAssertEqual(question.content.userInfo["row"] as? String, "approval-\(session.approvals[0].id)")
        attention.openNotification(question.content.userInfo)
        XCTAssertEqual(session.scrollAnchor, "approval-\(session.approvals[0].id)")
        XCTAssertTrue(session.approvals[0].pending, "Opening a question never answers it")
        session.approvals[0].resolve(.deny)
        XCTAssertNil(attention.notificationRequest(for: questionEntry), "Resolved requests cannot produce another alert")
    }

    /// A pane's place is its space, and its host's name when that is not this Mac: "release on mini". The tmux
    /// window's name (`dispatch-helper` under an agent Dispatch launched) is no part of it.
    func testANotificationPlaceIsTheSpaceAndARemoteHost() {
        let workspace = Workspace()
        var space = Space(name: "release", directory: "/tmp")
        let shell = SSHShell(destination: "mini", executable: "/usr/bin/false")
        space.panes[0].tabs[0].machine = .ssh(shell)
        let terminal = space.tabs[0].id, generation = System.uuid()
        workspace.hosts.begin(terminal, generation: generation, destination: "mini")
        workspace.hosts.update(terminal, generation: generation, destination: "mini",
            greeting: SSHGreeting(version: 1, host: "mini", boot: "test", uid: 501, home: "/tmp", capabilities: []), state: .connected)
        space.hostID = .authenticated("mini", uid: 501)
        workspace.spaces = [space]
        let entry = AttentionEntry.entries(workspace: workspace, sessions: [:]).first { $0.id == terminal }
        XCTAssertEqual(entry?.place, "release on " + workspace.hosts.record(space.hostID).name)
        XCTAssertEqual(workspace.hosts.record(space.hostID).name, "mini")
    }

    func testNotificationClickRevealsTheResponseAndDoesNotJumpIntoAnotherConversation() throws {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        controller.workspace.newLocalSpace()
        let id = controller.workspace.activeSurfaceID!
        let session = runtime.chat.session(for: id), attention = controller.attention
        defer { AppReplay.retire { runtime.chat.close(id) } }
        session.active = true; session.sessionID = "original"
        session.insert(ChatItem(id: "response", kind: .assistant, text: "Done."), turnID: "turn")
        session.turns[0].ended = .now
        let request = try XCTUnwrap(attention.notificationRequest(for: XCTUnwrap(attention.entries.first)))
        let rowID = try XCTUnwrap(request.content.userInfo["row"] as? String)
        session.scrollAnchor = "older-row"; session.followRevision = session.revision
        attention.openNotification(request.content.userInfo)
        XCTAssertTrue(session.showChat)
        XCTAssertEqual(session.scrollAnchor, rowID)
        XCTAssertEqual(session.scrollPosition.saved?.id, rowID)
        XCTAssertEqual(session.scrollPosition.restorationAnchor?.id, rowID, "The transcript realizes the response by identity")
        XCTAssertNil(session.followRevision)
        XCTAssertFalse(session.hasNewMessages)
        session.sessionID = "replacement"
        session.scrollAnchor = "new-conversation-row"; session.scrollPosition.clear()
        attention.openNotification(request.content.userInfo)
        XCTAssertEqual(session.scrollAnchor, "new-conversation-row")
        XCTAssertNil(session.scrollPosition.restorationAnchor, "Old notifications must not scroll a replacement conversation")
    }

    func testAttentionAndSettingsPresentation() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        let previousWorkspace = runtime.workspace
        controller.settings.values = Preferences()
        runtime.workspace = controller.workspace
        controller.workspace.newLocalSpace()
        let waiting = controller.workspace.activeSurfaceID!
        controller.workspace.updateTab(waiting, customTitle: "billing")
        controller.workspace.newLocalSpace()
        let active = controller.workspace.activeSurfaceID!
        runtime.chat.session(for: waiting).approvals = [PendingApproval(key: "approval", operation: "Run tests?") { _ in }]
        let window = MainWindow(contentRect: NSRect(x: 0, y: 0, width: 1180, height: 740),
                                styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        controller.window = window
        window.contentView = NSHostingView(rootView: MainView(workspace: controller.workspace, settings: controller.settings, controller: controller))
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire {
            window.contentView = nil; window.close()
            runtime.close([waiting, active])
            runtime.workspace = previousWorkspace
        } }
        try await Task.sleep(for: .milliseconds(400))
        let snapshot = try await PresentationTestSupport.capture(window, named: "attention-1e", in: "attention-validation")
        let text = try snapshot.text()
        XCTAssertTrue(text.contains("billing is waiting for input"), text)
        window.setContentSize(NSSize(width: 850, height: 1000))
        window.contentView = NSHostingView(rootView: SettingsView(store: controller.settings, workspace: controller.workspace))
        try await Task.sleep(for: .milliseconds(150))
        let root = try XCTUnwrap(window.contentView)
        let tabs = try await PresentationTestSupport.capture(window)
        // Notifications is a card on the Features page.
        let extra = try XCTUnwrap(tabs.recognizedText().first { $0.topCandidates(1).first?.string == "Features" })
        let point = NSPoint(x: extra.boundingBox.midX * root.bounds.width,
                            y: (root.isFlipped ? 1 - extra.boundingBox.midY : extra.boundingBox.midY) * root.bounds.height)
        try PresentationTestSupport.click(window, at: root.convert(point, to: nil))
        try await Task.sleep(for: .milliseconds(150))
        _ = try await PresentationTestSupport.capture(window, named: "settings-1o", in: "attention-validation")
        // AppKit fits the window to the desktop, which clips the page, and with the Files group the page outgrows a
        // 1080 pt display, so a capture of the whole scroll document cannot read it: the text drawn there can.
        try PresentationTestSupport.assertRendered("Notifications", in: root)
        // Its detail, or where macOS refuses Dispatch's banners (a test VM may), what says so in its place.
        let texts = try PresentationTestSupport.renderedText(root)
        XCTAssertTrue(texts.contains { $0.contains("dock badge and banner below tabs")
                                       || $0.contains("Notifications are off for Dispatch in System Settings.") }, "Rendered: \(texts)")
    }
}

/// A hidden chat's live output: unread is written once, attention runs one pass per main-actor turn however many
/// records arrived in it, and a pass that changes nothing calls neither the Dock nor Notification Centre.
extension AttentionTests {
    final class Notified: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        var marked: Bool { lock.withLock { value } }
        func mark() { lock.withLock { value = true } }
    }

    /// The pass a change scheduled runs before the test's continuation (both are main-queue jobs, in order).
    private func settle() async { for _ in 0..<8 { await Task.yield() } }

    private func reply(_ index: Int, turn: String) -> HelperChat.Record {
        .init(id: "reply-\(index)", turn: turn, kind: "assistant", text: "Fixture step \(index).", title: "", output: "",
              blocks: [], completed: true, exit_code: nil, patch: nil, time_ms: 1_750_000_000_000 + Int64(index) * 1000,
              documents: [], tool: nil, inline_reasoning: false)
    }

    func testHiddenChatOutputMarksUnreadOnceAndAttentionPassesOncePerBatch() async throws {
        let controller = AppDelegate(), runtime = TerminalRuntime.shared
        let previousWorkspace = runtime.workspace
        controller.settings.values = Preferences()
        // The Dock badge and Notification Centre only: no macOS notification permission prompt.
        controller.settings.values.attentionNotifications = false
        controller.settings.values.attentionSound = false
        runtime.workspace = controller.workspace
        controller.workspace.newLocalSpace()
        let hidden = try XCTUnwrap(controller.workspace.activeSurfaceID)
        controller.workspace.newTab()
        XCTAssertNotEqual(controller.workspace.activeSurfaceID, hidden)
        let chat = runtime.chat, session = chat.session(for: hidden)
        session.active = true; session.busy = true
        let attention = controller.attention
        defer {
            attention.stop()
            chat.close(hidden)
            runtime.workspace = previousWorkspace
        }
        attention.start()
        await settle()
        var expected = attention.effects
        XCTAssertEqual(expected.passes, 1)

        // A busy hidden chat, 50 records in 50 turns: the first marks it unread (one attention pass), the rest write nothing.
        var unreadWrites = 0
        for index in 0..<50 {
            let notified = Notified()
            withObservationTracking { _ = session.hasNewMessages } onChange: { notified.mark() }
            chat.receiveHelper(.records([reply(index, turn: "busy")]), session: session)
            if notified.marked { unreadWrites += 1 }
            await settle()
        }
        XCTAssertTrue(session.hasNewMessages)
        XCTAssertEqual(session.turns.flatMap(\.items).count, 50)
        XCTAssertEqual(unreadWrites, 1, "Only the first record of a hidden chat changes its unread flag")
        expected.passes += 1
        XCTAssertEqual(attention.effects, expected, "One pass for the unread change, and the badge (none) and alerts stay as they were")

        // Idle and unread, its transcript is what attention reads: five batches of ten records are five passes.
        session.busy = false
        await settle()
        expected.passes += 1
        XCTAssertEqual(attention.effects, expected)
        for batch in 0..<5 {
            chat.receiveHelper(.records((0..<10).map { reply(100 + batch * 10 + $0, turn: "idle") }), session: session)
            await settle()
        }
        expected.passes += 5
        XCTAssertEqual(attention.effects, expected, "A batch is one pass however many records it carries")

        // Waiting: the badge is set when its count changes, and unchanged passes leave it alone.
        session.approvals = [PendingApproval(key: "fixture-approval", operation: "Run tests?") { _ in }]
        await settle()
        expected.passes += 1; expected.badges += 1
        XCTAssertEqual(attention.effects, expected)
        XCTAssertEqual(NSApp.dockTile.badgeLabel, "1")
        for batch in 0..<3 {
            chat.receiveHelper(.records((0..<10).map { reply(200 + batch * 10 + $0, turn: "idle") }), session: session)
            await settle()
        }
        XCTAssertEqual(attention.effects.badges, expected.badges, "More output while waiting leaves the badge alone")
        XCTAssertEqual(attention.effects.removals, expected.removals)
        expected.passes = attention.effects.passes

        // The approval answered: its alert is retired once and the badge cleared once.
        session.approvals = []
        await settle()
        expected.passes += 1; expected.badges += 1; expected.removals += 1
        XCTAssertEqual(attention.effects, expected)
        XCTAssertNil(NSApp.dockTile.badgeLabel)
    }
}
