import DispatchWire
import Foundation
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// Opening a long thread draws its end only (`ChatThreadView.firstShown`): older rows draw as the top of what is drawn
/// comes near on the user's scroll, without moving the rows being read, and the helper's earlier page is asked for only at the very top.
@MainActor
final class ChatThreadWindowTests: RecordedCase {
    /// Each turn goes through Claude Code and the local Messages endpoint. Page reads during this setup are not
    /// opens caused by drawing the thread; the tests below record those separately once the real history is loaded.
    private struct PageReads {
        let route: UInt64
        let chat: UInt32
        let start: Int
        var reads: [Api.ChatOpenParams] {
            AppHelper.asked.withLock { $0.dropFirst(start).compactMap { ask in
                guard ask.route == route, case .chat(.open(let params)) = ask.command,
                      case .block(let key) = params.key, key.chat == chat else { return nil }
                return params
            } }
        }
    }

    private static func answer(_ index: Int, sentences: Int) -> String {
        "Answer " + String(format: "%02d", index) + ". "
            + String(repeating: "The handler writes the invoice before it checks the event id. ", count: sentences)
    }

    private static func reply(_ index: Int, sentences: Int) async throws {
        struct Reply: Encodable { let prompt: String, text: String }
        let rule = Reply(prompt: "Prompt " + String(format: "%02d", index) + ".", text: answer(index, sentences: sentences))
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        try await TestSupport.ask("claude-reply", text: String(decoding: encoder.encode(rule), as: UTF8.self))
    }

    private static func complete(_ chat: MobileChatSession, index: Int, sentences: Int) async throws {
        let answer = Self.answer(index, sentences: sentences)
        try await TestSupport.eventually { chat.transcript.rows.last?.item.text == answer && !chat.working }
        while chat.hasEarlier {
            chat.loadEarlier()
            try await TestSupport.eventually { !chat.loadingEarlier }
        }
    }

    /// `live`: the 40 turns go through Claude Code, for a case that sends the agent more (`busy` too).
    private func thread(sentences: Int = 5, queued: Bool = false, busy: Bool = false, live: Bool = false) async throws
        -> (MobileChatSession, PageReads, UIWindow) {
        addTeardownBlock { try await AppReplay.retire { try await TestSupport.ask("claude-reply") } }
        try await Self.reply(0, sentences: sentences)
        let route = try await TestSupport.open().route
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        func session(_ row: Api.ChatRow) -> MobileChatSession {
            MobileChatSession(key: ChatConversationKey(host: UUID(), node: "native:\(row.terminal ?? 0)"), hostName: "fixture",
                              drafts: ChatDraftRepository(store: ChatDraftMemoryStore()), outbox: outbox)
        }
        let row: Api.ChatRow, chat: MobileChatSession
        if busy || live {
            // The agent must really work or answer more, so its 40 turns go through Claude Code and the local Messages
            // endpoint (the real path stays covered here).
            row = try await TestSupport.claude("Prompt 00.", route: route)
            chat = session(row)
            _ = try await TestSupport.open(chat, row, route: route)
            try await Self.complete(chat, index: 0, sentences: sentences)
            for index in 1..<40 {
                try await Self.reply(index, sentences: sentences)
                _ = try await chat.sendConfirmed(text: "Prompt " + String(format: "%02d", index) + ".").get()
                try await Self.complete(chat, index: index, sentences: sentences)
            }
        } else {
            // The same 40 turns written as the conversation's transcript (Claude paused): typing them took about 20 s a
            // case. What is drawn and paged depends only on the rows, which are the live path's texts.
            let (found, conversation) = try await claudeConversation("Prompt 00.", route: route)
            row = found
            try await writeTranscript(conversation, ChatThreads.turns(pairs: (0..<40).map {
                ("Prompt " + String(format: "%02d", $0) + ".", Self.answer($0, sentences: sentences))
            }))
            chat = session(row)
            _ = try await TestSupport.open(chat, row, route: route)
            try await Self.complete(chat, index: 39, sentences: sentences)
        }
        XCTAssertEqual(chat.transcript.rows.count, 80)
        if busy {
            // The agent working: a 41st prompt the fixture's Messages API holds until the case ends.
            let barrier = TestSupport.barrier()
            addTeardownBlock { try await TestSupport.release(barrier) }
            _ = try await chat.sendConfirmed(text: "\(barrier) Prompt 40.").get()
            try await TestSupport.held(barrier)
            try await TestSupport.eventually { chat.working }
        }
        if queued {
            _ = outbox.add(ChatOutboxItem(key: chat.key, conversation: chat.conversation, text: "Also cover invoice.paid",
                                         state: .paused("Paused after Stop.")))
        }
        let pages = PageReads(route: route, chat: row.chat, start: AppHelper.asked.withLock { $0.count })
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.rootViewController = UIHostingController(rootView: NavigationStack {
            ChatThreadView(session: chat, space: "app", directory: "/work/app")
        })
        window.isHidden = false
        return (chat, pages, window)
    }

    /// The rows drawn, by their text's label.
    private func drawn(_ window: UIWindow) -> [String: CGRect] {
        var drawn: [String: CGRect] = [:]
        for element in AccessibilityLabelTests.elements(in: window) {
            guard let label = element.accessibilityLabel,
                  let range = label.range(of: #"(Earlier )?(Prompt|Answer) \d\d\."#, options: .regularExpression) else { continue }
            drawn[String(label[range])] = element.accessibilityFrame
        }
        return drawn
    }

    /// The user's drag to `offset` (the top by default).
    private func drag(_ scroll: UIScrollView, to offset: CGFloat? = nil) {
        scroll.delegate?.scrollViewWillBeginDragging?(scroll)
        scroll.setContentOffset(CGPoint(x: 0, y: offset ?? -scroll.adjustedContentInset.top), animated: false)
        scroll.delegate?.scrollViewDidEndDragging?(scroll, willDecelerate: false)
    }

    /// The rows drawn once their frames stop changing (accessibility frames follow a scroll a moment later).
    private func settled(_ window: UIWindow) async throws -> [String: CGRect] {
        var last: [String: CGRect] = [:]
        try await TestSupport.eventually {
            let now = drawn(window)
            defer { last = now }
            return !now.isEmpty && now == last
        }
        return last
    }

    /// The thread's scroll view: the tallest content (the composer's text view scrolls too).
    private func scrollView(_ view: UIView) -> UIScrollView? {
        var views: [UIScrollView] = []
        func walk(_ view: UIView) {
            if let scroll = view as? UIScrollView, !(scroll is UITextView) { views.append(scroll) }
            view.subviews.forEach(walk)
        }
        walk(view)
        return views.max { $0.contentSize.height < $1.contentSize.height }
    }

    /// Upstream (ChatThreadWindowTests.swift:97-139) on a real Claude thread. The setup read every earlier
    /// page while the conversation was built, so the phone holds the whole thread: its first prompt draws at the top
    /// with no page asked for (upstream's scripted helper still had one earlier page to give there).
    func testAThreadOpensOnItsEndAndDrawsOlderRowsInPlaceNearItsTop() async throws {
        let (chat, pages, window) = try await thread()
        defer { window.isHidden = true }
        var shown: [String: CGRect] = [:]
        try await TestSupport.eventually(diagnostic: "\(shown.keys.sorted())") {
            shown = drawn(window)
            return shown["Answer 39."] != nil
        }
        XCTAssertLessThan(shown.count, 40, "only the end is drawn: \(shown.keys.sorted())")
        let opened = shown.count
        XCTAssertNil(shown["Prompt 00."])
        XCTAssertTrue(pages.reads.isEmpty, "opening asks for no earlier page")

        // A screen from the top, nothing more draws; dragged on to the top, older rows draw above, and the rows in view
        // move by the drag alone. The drag here sets the offset with no touch, which the thread takes for its own layout
        // until it has settled into its window (`ChatFollow.settlingTime`; a real drag ends that at once).
        try await Task.sleep(for: ChatFollow.settlingTime + .milliseconds(200))
        let scroll = try XCTUnwrap(scrollView(window))
        let below = scroll.bounds.height - scroll.adjustedContentInset.top
        drag(scroll, to: below)
        let before = try await settled(window)
        XCTAssertEqual(before.count, opened, "a screen from the top draws nothing more")
        let row = try XCTUnwrap(before.filter { $0.value.minY > 0 && $0.value.maxY < window.bounds.height }
            .min { $0.value.minY < $1.value.minY }, "a row in view: \(before)")
        drag(scroll)
        try await TestSupport.eventually(diagnostic: "offset \(scroll.contentOffset.y) of \(scroll.contentSize.height)") {
            drawn(window).count > opened
        }
        let after = try await settled(window)
        XCTAssertEqual(after[row.key]?.minY ?? -1, row.value.minY + scroll.bounds.height, accuracy: 1,
                       "\(row.key) moves by the drag only while older rows draw above it")
        XCTAssertTrue(pages.reads.isEmpty, "older rows the phone has draw without a page")

        // At the very top the thread's first prompt draws, still without a page: the phone has every row.
        try await TestSupport.eventually(timeout: .seconds(10)) {
            drag(scroll)
            return drawn(window)["Prompt 00."] != nil
        }
        XCTAssertTrue(pages.reads.isEmpty)
        XCTAssertFalse(chat.hasEarlier)
    }

    func testShortRowsOpenWithAScreenFullOfThem() async throws {
        let (_, helper, window) = try await thread(sentences: 0)
        defer { window.isHidden = true }
        var shown: [String: CGRect] = [:]
        try await TestSupport.eventually(diagnostic: "\(shown.keys.sorted())") {
            shown = drawn(window)
            return shown["Answer 39."] != nil
        }
        XCTAssertGreaterThan(shown.count, 20, "rows a third the height: three times as many")
        XCTAssertLessThan(shown.count, 80, "the thread draws what fills the screen, not the page")
        XCTAssertTrue(helper.reads.isEmpty)
    }

    func testOpeningAgainAsksForNoEarlierPage() async throws {
        let (_, helper, window) = try await thread()
        defer { window.isHidden = true }
        for _ in 0..<3 {
            try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
            let root = window.rootViewController
            window.rootViewController = nil
            try await TestSupport.eventually { drawn(window).isEmpty }
            window.rootViewController = root
        }
        try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
        XCTAssertTrue(helper.reads.isEmpty, "each open drew from the page it had")
    }

    /// The thread's end is in view: its last point sits at the bottom of what the bars leave.
    private func atEnd(_ scroll: UIScrollView) -> Bool {
        scroll.contentOffset.y + scroll.bounds.height - scroll.adjustedContentInset.bottom >= scroll.contentSize.height - 2
    }

    func testOpeningAgainShowsTheEnd() async throws {
        try await openingAgainShowsTheEnd(busy: false)
    }

    /// The same while the agent works: the working row under the last message is the end, every time (upstream 00bcfa5).
    func testOpeningAgainWhileTheAgentWorksShowsTheWorkingRow() async throws {
        try await openingAgainShowsTheEnd(busy: true)
    }

    private func openingAgainShowsTheEnd(busy: Bool) async throws {
        let (chat, _, window) = try await thread(busy: busy)
        if busy { try await TestSupport.eventually { chat.working } }
        defer { window.isHidden = true }
        // The space's screen and the tab's chat pushed over it, as Spaces does: each push is a new thread view, laid out
        // before the navigation bar's inset arrives.
        let pushed = PushedThread()
        window.rootViewController = UIHostingController(rootView: PushedThreadRoot(pushed: pushed, chat: chat))
        for open in 0..<3 {
            pushed.open = true
            try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
            _ = try await settled(window)
            try await Task.sleep(for: .milliseconds(800))
            let scroll = try XCTUnwrap(scrollView(window))
            XCTAssertTrue(atEnd(scroll), "open \(open): offset \(scroll.contentOffset.y) + \(scroll.bounds.height) − \(scroll.adjustedContentInset.bottom) of \(scroll.contentSize.height)")
            if busy {
                let row = AccessibilityLabelTests.elements(in: window).first { $0.accessibilityLabel?.contains(" is thinking") == true }
                let frame = try XCTUnwrap(row?.accessibilityFrame, "open \(open): the working row")
                XCTAssertLessThanOrEqual(frame.maxY, window.bounds.height - scroll.adjustedContentInset.bottom + 2,
                                         "open \(open): the working row in view: \(frame)")
            }
            pushed.open = false
            try await TestSupport.eventually { drawn(window).isEmpty }
            try await Task.sleep(for: .milliseconds(500))
        }
    }
}

@Observable @MainActor private final class PushedThread { var open = false }

private struct PushedThreadRoot: View {
    @Bindable var pushed: PushedThread
    let chat: MobileChatSession
    var body: some View {
        NavigationStack {
            Text("Space")
                .navigationDestination(isPresented: $pushed.open) {
                    ChatThreadView(session: chat, space: "app", directory: "/work/app").id("conversation")
                }
        }
    }
}

/// Leaving a conversation's tab and opening it again keeps the place (`MobileChatSession.readingPosition`).
extension ChatThreadWindowTests {
    /// Read back a screen and a half, then left for the space and opened again: the row read sits where it was, the
    /// thread does not follow its end, and the turn that came meanwhile counts into the jump button.
    func testOpeningAgainKeepsThePlaceRead() async throws {
        // A real turn comes while the tab is away: the agent answers, so the thread is a live one.
        let (chat, helper, window) = try await thread(live: true)
        defer { window.isHidden = true }
        let pushed = PushedThread()
        window.rootViewController = UIHostingController(rootView: PushedThreadRoot(pushed: pushed, chat: chat))
        pushed.open = true
        try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
        _ = try await settled(window)
        try await Task.sleep(for: .milliseconds(800))
        let scroll = try XCTUnwrap(scrollView(window))
        drag(scroll, to: scroll.contentOffset.y - scroll.bounds.height * 1.5)
        let before = try await settled(window)
        let read = try XCTUnwrap(before.filter { $0.value.minY > 140 && $0.value.maxY < window.bounds.height - 140 }
            .min { $0.value.minY < $1.value.minY }, "a row in view: \(before)")
        XCTAssertNotNil(chat.readingPosition, "the place is kept when the scroll stops")

        pushed.open = false
        try await TestSupport.eventually { drawn(window).isEmpty }
        // A real turn comes while the tab is away.
        try await Self.reply(40, sentences: 5)
        _ = try await chat.sendConfirmed(text: "Prompt 40.").get()
        try await Self.complete(chat, index: 40, sentences: 5)
        XCTAssertEqual(chat.transcript.rows.count, 82)

        pushed.open = true
        try await TestSupport.eventually { drawn(window)[read.key] != nil }
        try await Task.sleep(for: .milliseconds(1200))
        let after = try await settled(window)
        let again = try XCTUnwrap(scrollView(window))
        XCTAssertEqual(after[read.key]?.minY ?? -1, read.value.minY, accuracy: 2, "\(read.key) where it was read")
        XCTAssertFalse(atEnd(again), "not at the end")
        XCTAssertGreaterThan(after["Answer 40."]?.minY ?? .infinity, window.bounds.height, "the new turn is below the screen")
        let labels = AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel)
        XCTAssertTrue(labels.contains { $0.hasPrefix("Jump to latest") }, "the button for the new turn: \(labels)")
    }

    /// Left at its end with a message queued under it: it opens at its end again, the queue in view, and the place
    /// read before is forgotten (upstream ; its scripted queue item is a paused outbox row here, on a real
    /// Claude thread, so the queue shows as the verified conversation's folded card).
    func testOpeningAgainAtTheEndShowsTheEndAndTheQueue() async throws {
        let (chat, _, window) = try await thread(queued: true)
        defer { window.isHidden = true }
        try await TestSupport.eventually { !chat.queueRows.isEmpty }
        let pushed = PushedThread()
        window.rootViewController = UIHostingController(rootView: PushedThreadRoot(pushed: pushed, chat: chat))
        pushed.open = true
        try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
        _ = try await settled(window)
        try await Task.sleep(for: .milliseconds(800))
        // Up, then back down to the end.
        let scroll = try XCTUnwrap(scrollView(window))
        let end = scroll.contentOffset.y
        drag(scroll, to: end - scroll.bounds.height)
        _ = try await settled(window)
        XCTAssertNotNil(chat.readingPosition)
        drag(scroll, to: end)
        _ = try await settled(window)
        try await TestSupport.eventually { chat.readingPosition == nil }

        pushed.open = false
        try await TestSupport.eventually { drawn(window).isEmpty }
        pushed.open = true
        try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
        _ = try await settled(window)
        try await Task.sleep(for: .milliseconds(800))
        let again = try XCTUnwrap(scrollView(window))
        XCTAssertTrue(atEnd(again), "offset \(again.contentOffset.y) of \(again.contentSize.height)")
        let labels = AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel)
        XCTAssertTrue(labels.contains { $0.contains("Also cover invoice.paid") }, "the queue in view: \(labels)")
    }
}

/// A busy phone lays a pushed thread out before it is in the window (`ChatFollower.attached`).
extension ChatThreadWindowTests {
    /// A layout moves the thread off its end while it is out of the window (on a phone, the bars' inset arriving on a
    /// push), and nothing changes once it is in: the thread still shows its end.
    func testAMoveBeforeTheWindowStillShowsTheEnd() async throws {
        let (_, _, window) = try await thread()
        defer { window.isHidden = true }
        let controller = try XCTUnwrap(window.rootViewController)
        try await TestSupport.eventually { drawn(window)["Answer 39."] != nil }
        _ = try await settled(window)
        try await Task.sleep(for: .milliseconds(800))
        let scroll = try XCTUnwrap(scrollView(window))
        XCTAssertTrue(atEnd(scroll))
        window.rootViewController = nil
        scroll.contentOffset.y -= 122
        window.rootViewController = controller
        try await Task.sleep(for: .milliseconds(800))
        XCTAssertTrue(atEnd(scroll), "offset \(scroll.contentOffset.y) + \(scroll.bounds.height) − \(scroll.adjustedContentInset.bottom) of \(scroll.contentSize.height)")
    }
}
