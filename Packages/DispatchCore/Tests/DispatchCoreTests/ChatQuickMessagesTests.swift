import DispatchCore
import XCTest

final class ChatQuickMessagesTests: XCTestCase {
    func testTheStandardOnesComeBackFromTheirSavedForm() {
        XCTAssertEqual(ChatQuickMessages.standard.texts, ["Work on this", "Swarm it", "TL;DR"])
        XCTAssertEqual(ChatQuickMessages(rawValue: ChatQuickMessages.standard.rawValue), .standard)
        XCTAssertEqual(ChatQuickMessages(rawValue: "").texts, [], "a list the user emptied stays empty")
    }

    func testAMessageIsOneLineAndTheListHasNoBlanksOrRepeats() {
        XCTAssertEqual(ChatQuickMessages(["  Fix this ", "", "   ", "Fix this", "Two\nlines", "Esc\u{1B}ape"]).texts,
                       ["Fix this", "Two lines", "Esc ape"])
        XCTAssertEqual(ChatQuickMessages((0..<40).map { "Message \($0)" }).texts.count, ChatQuickMessages.limit)
        XCTAssertEqual(ChatQuickMessages([String(repeating: "a", count: 2_000)]).texts.first?.count, ChatQuickMessages.length)
    }
}
