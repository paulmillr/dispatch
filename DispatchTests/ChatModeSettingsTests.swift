import XCTest
@testable import DispatchApp

/// Settings › Features › Chat mode's options and the fixed double-Escape stop shortcut.
@MainActor final class ChatModeSettingsTests: RecordedCase {
    func testRemovedKeyboardSettingsAreIgnoredAndCurrentChoicesRoundTrip() throws {
        let old = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8))
        XCTAssertEqual(old.chatAgentStart, .chat)
        XCTAssertEqual(old.chatToolSteps, .working)
        let saved = try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatToolSteps":"current"}"#.utf8))
        XCTAssertEqual(saved.chatToolSteps, .working, "the name earlier versions saved")
        let all = try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatToolSteps":"all"}"#.utf8))
        XCTAssertEqual(all.chatToolSteps, .working, "All steps, which is gone, reads as the default")
        var changed = Preferences()
        changed.chatAgentStart = .terminal
        changed.chatToolSteps = .collapsed
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(changed)), changed)
        let removed = try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatEscapeStop":"once","chatControlDExits":false}"#.utf8))
        XCTAssertEqual(removed, old)
        let encoded = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(removed)) as? [String: Any])
        XCTAssertNil(encoded["chatEscapeStop"])
        XCTAssertNil(encoded["chatControlDExits"])
    }

    func testTerminalStartKeepsTheLaunchCoverAway() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: nil)
        let session = chat.session(for: System.uuid())
        chat.agentStart = .terminal
        chat.terminalSubmitted("codex", tab: session.id)
        XCTAssertNil(session.launchingAgent, "the terminal stays in front: nothing covers it for Chat")
        chat.agentStart = .chat
        chat.terminalSubmitted("codex", tab: session.id)
        XCTAssertEqual(session.launchingAgent, "codex")
    }

    func testEscapeTwiceArmsTheStopFirst() throws {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: nil)
        defer { AppReplay.retire { chat.stop() } }
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true; session.busy = true
        session.helper = HelperChat(terminal: 0)
        session.draft = "Keep this draft"
        XCTAssertTrue(chat.escapeStop(session, at: 10))
        XCTAssertEqual(session.stopArmedAt, 10)
        XCTAssertNil(session.interruptionID, "the first Esc stops nothing")
        XCTAssertTrue(chat.escapeStop(session, at: 11.5))
        XCTAssertEqual(session.stopArmedAt, 11.5, "a late second press arms again")
        XCTAssertNil(session.interruptionID)
        session.busy = false
        XCTAssertFalse(chat.escapeStop(session, at: 12), "nothing to stop: Esc goes on as usual")
        XCTAssertNil(session.stopArmedAt)
        session.busy = true
        XCTAssertTrue(chat.escapeStop(session, at: 13))
        XCTAssertTrue(chat.escapeStop(session, at: 13.5))
        XCTAssertNotNil(session.interruptionID, "A second press within a second stops the turn")
        XCTAssertNil(session.stopArmedAt)
        XCTAssertEqual(session.draft, "Keep this draft")
    }

    func testToolStepsSetHowGroupsStartUntilTheUserChooses() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: nil)
        let session = chat.session(for: System.uuid())
        let group = ChatToolGroup(id: "g", children: [])
        XCTAssertFalse(session.groupIsExpanded(group), "a finished group starts collapsed")
        chat.toolSteps = .collapsed
        XCTAssertEqual(session.toolSteps, .collapsed, "every chat takes the setting")
        XCTAssertFalse(session.groupIsExpanded(group))
        session.setGroupExpanded(group, true)
        XCTAssertTrue(session.groupIsExpanded(group), "the user's choice wins")
        XCTAssertEqual(chat.session(for: System.uuid()).toolSteps, .collapsed, "and new chats start with it")
    }

    func testQuickMessagesRoundTripAndAnEmptiedListStaysEmpty() throws {
        let old = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8))
        XCTAssertEqual(old.chatQuickMessages, ["Work on this", "Swarm it", "TL;DR"])
        XCTAssertTrue(old.chatQuickMessagesShown)
        var changed = Preferences()
        changed.chatQuickMessages = ["Fix this", "/compact"]
        changed.chatQuickMessagesShown = false
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(changed)), changed)
        let edited = try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatQuickMessages":[" Fix this ","","Fix this"]}"#.utf8))
        XCTAssertEqual(edited.chatQuickMessages, ["Fix this"])
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: Data(#"{"chatQuickMessages":[]}"#.utf8)).chatQuickMessages, [])
    }

    func testQuickMessagesAreOfferedOnlyToAnAgentThatIsDone() {
        let chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: ChatDraftMemoryStore()), defaults: nil)
        defer { AppReplay.retire { chat.stop() } }
        let session = chat.session(for: System.uuid())
        session.active = true; session.showChat = true
        session.helper = HelperChat(terminal: 0)
        session.turns = [ChatTurn(id: "t", started: Date(timeIntervalSince1970: 1), ended: Date(timeIntervalSince1970: 2), items: [
            ChatItem(id: "u", kind: .user, text: "Review it"), ChatItem(id: "a", kind: .assistant, text: "Three problems")])]
        XCTAssertFalse(chat.offersQuickMessages(session), "turned off in Settings")
        chat.quickMessages = ["Work on this"]
        XCTAssertTrue(chat.offersQuickMessages(session))
        session.busy = true
        XCTAssertFalse(chat.offersQuickMessages(session), "the agent works")
        session.busy = false
        chat.editQuickMessage("Work on this", in: session)
        XCTAssertEqual(session.draft, "Work on this")
        XCTAssertEqual(session.drafts.current.selection, NSRange(location: 12, length: 0), "the caret after it")
        XCTAssertTrue(chat.offersQuickMessages(session), "typing keeps the row's place")
        chat.sendQuickMessage("Swarm it", to: session)
        XCTAssertEqual(session.draft, "Work on this", "a draft is never replaced")
        XCTAssertFalse(chat.sendQuickMessage(at: 0, to: session), "nor by its key")
        session.drafts.discard()
        XCTAssertFalse(chat.sendQuickMessage(at: 1, to: session), "there is only one")
        session.turns = []
        XCTAssertFalse(chat.offersQuickMessages(session), "the agent has said nothing yet")
    }
}
