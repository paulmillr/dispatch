import DispatchWire
import Foundation
import XCTest
@preconcurrency import Term
@testable import DispatchMobile

/// A terminal attached without a view (the Chat segment's case): output parsed in coalesced batches, the screen
/// published to the helper at most 30 times a second, scrollback chosen by backend kind, and presences shared and
/// reattached by topology key.
@MainActor
final class TerminalPresenceTests: RecordedCase {
    private func opened(_ terminal: TestSupport.Terminal, since start: Int) -> [UInt32] {
        AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
            guard $0.route == terminal.feed.route, case .pty(.open(let params)) = $0.command,
                  UInt64(params.pane) == terminal.feed.terminal else { return nil }
            return params.object
        }
    }

    private func closed(_ object: UInt32, route: UInt64, since start: Int) -> Bool {
        AppHelper.asked.withLock { Array($0.dropFirst(start)) }.contains {
            if $0.route == route, case .pty(.close(let params)) = $0.command { return params.object == object }
            return false
        }
    }

    private func screen(_ presence: TerminalPresence) -> String {
        presence.session.locked { String(decoding: presence.session.surface.readText(.viewport), as: UTF8.self) }
    }

    func testAPresenceIsAttachedOnlyWhileUsedAndKeepsItsLastScreen() async throws {
        let first = try await TestSupport.fixtureTerminal(), second = try await TestSupport.fixtureTerminal()
        let start = AppHelper.asked.withLock { $0.count }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:fixture")
        let presence = presences.open(key, feed: first.feed, terminal: first.feed.terminal, route: first.feed.route)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertFalse(presence.attached, "made, not attached: nobody uses it yet")
        XCTAssertTrue(opened(first, since: start).isEmpty)
        presences.retain(key)
        presences.retain(key)
        try await TestSupport.eventually { self.opened(first, since: start).count == 1 }
        let object = try XCTUnwrap(opened(first, since: start).first)
        try await first.output(Data("\u{1B}[2J\u{1B}[Hlast screen".utf8))
        try await TestSupport.eventually { self.screen(presence) == "last screen" }
        presences.release(key)
        XCTAssertTrue(presence.attached, "the chat still uses it")
        presences.release(key)
        XCTAssertFalse(presence.attached, "the last user let go")
        try await TestSupport.eventually { self.closed(object, route: first.feed.route, since: start) }
        XCTAssertTrue(presences.presence(key) === presence, "kept for an instant redisplay")
        XCTAssertEqual(screen(presence), "last screen")
        presences.stopAll(host: key.host)
        XCTAssertTrue(opened(second, since: start).isEmpty)
        _ = presences.open(key, feed: second.feed, terminal: second.feed.terminal, route: second.feed.route)
        presences.retain(key)
        XCTAssertEqual(screen(presence), "last screen", "no empty frame before the repaint")
        try await TestSupport.eventually { self.opened(second, since: start).count == 1 }
        try await second.output(Data("\u{1B}[2J\u{1B}[Hfresh".utf8))
        try await TestSupport.eventually { self.screen(presence) == "fresh" }
        XCTAssertEqual(opened(first, since: start).count, 1)
        presences.release(key)
        presences.release(key)
        XCTAssertFalse(presence.attached)
        presences.close(key)
    }

    func testShowingATerminalAgainKeepsItsNewAttachment() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let start = AppHelper.asked.withLock { $0.count }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:fixture")
        let presence = presences.open(key, feed: terminal.feed, terminal: terminal.feed.terminal, route: terminal.feed.route)
        presences.retain(key)
        try await TestSupport.eventually { self.opened(terminal, since: start).count == 1 }
        presences.release(key)
        presences.retain(key)
        try await TestSupport.eventually { self.opened(terminal, since: start).count == 2 }
        let object = try XCTUnwrap(opened(terminal, since: start).last)
        try await Task.sleep(for: .milliseconds(200))
        presence.feed.send(Data("x".utf8))
        try await TestSupport.eventually { try await terminal.input() == Data("x".utf8) }
        XCTAssertFalse(closed(object, route: terminal.feed.route, since: start), "The new attachment was cancelled")
        XCTAssertTrue(presence.attached)
        XCTAssertNil(presence.ended)
        presences.close(key)
    }

    func testPresencesAreSharedByKeyAndReattachAfterAReconnect() async throws {
        let first = try await TestSupport.fixtureTerminal()
        let connection = try await TestSupport.fixtureTerminal()
        let second = try await TestSupport.fixtureTerminal(route: connection.feed.route)
        XCTAssertNotEqual(first.feed.terminal, second.feed.terminal)
        XCTAssertNotEqual(first.feed.route, second.feed.route)
        let start = AppHelper.asked.withLock { $0.count }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:fixture")
        let presence = presences.open(key, feed: first.feed, terminal: first.feed.terminal, route: first.feed.route)
        presences.retain(key)
        try await TestSupport.eventually { self.opened(first, since: start).count == 1 }
        let object = try XCTUnwrap(opened(first, since: start).first)
        try await first.output(Data("\u{1B}[2J\u{1B}[Hbefore".utf8))
        try await TestSupport.eventually { self.screen(presence) == "before" }
        XCTAssertTrue(presences.open(key, feed: first.feed, terminal: first.feed.terminal, route: first.feed.route) === presence)
        XCTAssertEqual(opened(first, since: start).count, 1, "The same terminal is not attached twice")
        let reopened = presences.open(key, feed: second.feed, terminal: second.feed.terminal, route: second.feed.route)
        XCTAssertTrue(reopened === presence)
        try await TestSupport.eventually { self.opened(second, since: start).count == 1 }
        try await TestSupport.eventually { self.closed(object, route: first.feed.route, since: start) }
        try await second.output(Data("\u{1B}[2J\u{1B}[Hafter".utf8))
        try await TestSupport.eventually { self.screen(presence) == "after" }
        presences.close(key)
        XCTAssertNil(presences.presence(key))
        XCTAssertFalse(presence.attached)
    }

    func testAReconnectWithTheSameNodeIdReattachesThroughTheNewClient() async throws {
        let first = try await TestSupport.fixtureTerminal(), second = try await TestSupport.fixtureTerminal()
        XCTAssertEqual(first.feed.terminal, second.feed.terminal, "A new helper starts its pane IDs again")
        let start = AppHelper.asked.withLock { $0.count }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:fixture")
        let presence = presences.open(key, feed: first.feed, terminal: first.feed.terminal, route: first.feed.route)
        presences.retain(key)
        try await TestSupport.eventually { self.opened(first, since: start).count == 1 }
        presences.stopAll(host: key.host)
        let reopened = presences.open(key, feed: second.feed, terminal: second.feed.terminal, route: second.feed.route)
        XCTAssertTrue(reopened === presence)
        try await TestSupport.eventually { self.opened(second, since: start).count == 1 }
        XCTAssertEqual((presence.feed as? MobilePaneFeed)?.route, second.feed.route)
        XCTAssertEqual(opened(first, since: start).count, 1, "Nothing is attached again on the old client")
        presences.close(key)
    }

    /// A program's clipboard write reaches the pasteboard only from a feed that may write it (a plain shell's pane feed,
    /// `MobilePaneFeed(clipboardWrite: true)`), and the presence's configuration says so through a font change; a
    /// helper pane's write, or one a local emulator parsed from a feed without the right, never does (ported from the
    /// plain-shell clipboard test: its write now comes as the helper's copy event, `.clipboard`).
    func testClipboardWritesReachThePasteboardOnlyFromAFeedThatMay() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let write = "\u{1B}]52;c;\(Data("copied on the host".utf8).base64EncodedString())\u{7}"
        var copied: [String] = []
        let plain = TerminalPresence(feed: MobilePaneFeed(route: terminal.feed.route, terminal: terminal.feed.terminal, clipboardWrite: true),
                                     configuration: TerminalConfiguration())
        plain.pasteboard = { copied.append($0) }
        XCTAssertTrue(plain.configuration.clipboardWrite)
        XCTAssertEqual(plain.configuration.config().clipboardWrite.rawValue, "allow")
        var bigger = plain.configuration
        bigger.fontSize += 2
        bigger.clipboardWrite = false
        plain.configure(bigger)
        XCTAssertTrue(plain.configuration.clipboardWrite, "A new font size keeps the feed's clipboard choice")
        plain.start()
        try await TestSupport.eventually { plain.attached }
        try await terminal.output(Data(write.utf8))
        try await TestSupport.eventually { !copied.isEmpty }
        XCTAssertEqual(copied, ["copied on the host"])
        plain.stop()

        let helper = TerminalPresence(feed: terminal.feed, configuration: TerminalConfiguration())
        helper.pasteboard = { copied.append($0) }
        helper.start()
        try await TestSupport.eventually { helper.attached }
        try await terminal.output(Data((write + "\u{1B}[2J\u{1B}[Hhelperdone").utf8))
        try await TestSupport.eventually { helper.session.locked { String(decoding: helper.session.surface.readText(.viewport), as: UTF8.self) }.contains("helperdone") }
        try await Task.sleep(for: .milliseconds(50))
        helper.stop()

        let deniedTerminal = try await TestSupport.fixtureTerminal(Data(write.utf8) + Data("done".utf8))
        let denied = TerminalPresence(feed: deniedTerminal.feed, configuration: TerminalConfiguration())
        denied.pasteboard = { copied.append($0) }
        XCTAssertFalse(denied.configuration.clipboardWrite)
        XCTAssertEqual(denied.configuration.config().clipboardWrite.rawValue, "deny")
        denied.start()
        try await deniedTerminal.output(Data("\u{1B}[2J\u{1B}[H".utf8) + deniedTerminal.initial)
        try await TestSupport.eventually { denied.session.locked { String(decoding: denied.session.surface.readText(.viewport), as: UTF8.self) } == "done" }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(copied, ["copied on the host"], "Nothing from a feed without clipboard writes")
        denied.stop()
    }

    /// The original plain-shell policy includes the host's read: the phone never lends it the pasteboard. The
    /// write/denial checks use the actual helper feed above, and the read's actual reply goes to the child's raw stdin.
    func testClipboardWritesReachThePasteboardOnlyFromAPlainShell() async throws {
        try await testClipboardWritesReachThePasteboardOnlyFromAFeedThatMay()
        let terminal = try await TestSupport.fixtureTerminal()
        let plain = TerminalPresence(feed: MobilePaneFeed(route: terminal.feed.route, terminal: terminal.feed.terminal, clipboardWrite: true),
                                     configuration: TerminalConfiguration())
        plain.start()
        defer { plain.stop() }
        try await TestSupport.eventually { plain.current }
        // The helper preserves the request's OSC terminator (its PTY owner tests both forms); use ST for the
        // original test's exact empty-answer bytes.
        try await terminal.output(Data("\u{1B}]52;c;?\u{1B}\\".utf8))
        var read = Data()
        try await TestSupport.eventually {
            read = try await terminal.input()
            return !read.isEmpty
        }
        XCTAssertEqual(String(decoding: read, as: UTF8.self), "\u{1B}]52;c;\u{1B}\\", "A read gets an empty answer")
    }

    func testPresenceParsesAndPublishesWithoutAView() async throws {
        let feed = ScriptedTerminalFeed(output: Data("\u{1B}[32m$\u{1B}[0m claude\r\n> \u{1B}[2mtry \"fix the tests\"\u{1B}[0m\r\u{1B}[2C".utf8))
        let presence = TerminalPresence(feed: feed, grid: (columns: 60, rows: 20), configuration: TerminalConfiguration())
        presence.start()
        XCTAssertEqual(feed.record.attachments.first?.columns, 60)
        XCTAssertEqual(feed.record.attachments.first?.rows, 20)
        try await TestSupport.eventually { self.screen(presence).hasPrefix("$ claude\n> try \"fix the tests\"") }
        presence.stop()
        XCTAssertEqual(feed.record.detaches, 1)
    }

    /// Many small outputs become few parse batches; every byte arrives and the last screen is drawn.
    func testSmallOutputsAreCoalescedAndPublicationsThrottled() async throws {
        let line = "0123456789abcdefghijklmnopqr\n"  // 29 bytes, the spike's average tmux frame
        let count = 20_000
        let output = Data(String(repeating: line, count: count).utf8) + Data("\u{1B}[H\u{1B}[2Jdone".utf8)
        let feed = ScriptedTerminalFeed(output: output, options: .init(chunk: 29))
        let presence = TerminalPresence(feed: feed, grid: (columns: 40, rows: 10), configuration: TerminalConfiguration())
        presence.start()
        try await TestSupport.eventually(timeout: .seconds(30)) { presence.session.frameStats().bytesFed == output.count }
        let stats = presence.session.frameStats()
        XCTAssertLessThan(stats.batches, count, "Coalesced: \(stats.batches) batches for \(count) events (the ratio depends on timing)")
        try await TestSupport.eventually { self.screen(presence) == "done" }
        presence.stop()
    }

    func testInboxKeepsOrderAndLimitsBatches() {
        let inbox = TerminalInbox()
        XCTAssertEqual(inbox.append(Data("ab".utf8)), .signal)
        XCTAssertEqual(inbox.append(Data("cdef".utf8)), .queued)
        XCTAssertEqual(inbox.take(limit: 4), Data("abcd".utf8))
        XCTAssertEqual(inbox.take(limit: 4), Data("ef".utf8))
        XCTAssertNil(inbox.take(limit: 4))
        XCTAssertEqual(inbox.append(Data("g".utf8)), .signal)
        inbox.clear()
        XCTAssertNil(inbox.take(limit: 4))
    }

    /// Batches are taken by moving a read position, the taken bytes dropped only once they are half the buffer: what
    /// comes out is every byte once, in order, while appends and takes interleave across compactions.
    func testInboxTakesInOrderAcrossCompactions() {
        let inbox = TerminalInbox()
        var sent = Data(), received = Data()
        for round in 0..<40 {
            let chunk = Data((0..<(97 * (round % 7 + 1))).map { UInt8(truncatingIfNeeded: $0 &+ round) })
            sent.append(chunk)
            _ = inbox.append(chunk)
            if round % 3 != 0, let batch = inbox.take(limit: 150) { received.append(batch) }
            XCTAssertEqual(inbox.count, sent.count - received.count)
        }
        while let batch = inbox.take(limit: 150) { received.append(batch) }
        XCTAssertEqual(received, sent)
        XCTAssertEqual(inbox.count, 0)
    }

    func testInboxRejectsAnEntireAppendAtItsByteLimit() {
        let inbox = TerminalInbox(limit: 5)
        XCTAssertEqual(inbox.append(Data("abc".utf8)), .signal)
        XCTAssertEqual(inbox.append(Data("def".utf8)), .overflow)
        XCTAssertEqual(inbox.take(limit: 10), Data("abc".utf8), "An overflowing event is never partly appended")
    }

    func testRemoteClipboardEventsDoNotChangeThePasteboard() async throws {
        let previous = UIPasteboard.general.string
        defer { AppReplay.retire { UIPasteboard.general.string = previous } }
        UIPasteboard.general.string = "kept"
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let presence = TerminalPresence(feed: feed, configuration: TerminalConfiguration())
        presence.start()
        try await terminal.output(Data("\u{1B}]52;c;\(Data("host-controlled".utf8).base64EncodedString())\u{7}".utf8))
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(UIPasteboard.general.string, "kept")
        XCTAssertEqual(presence.configuration.config().clipboardWrite.rawValue, "deny")
        presence.stop()
    }

    /// A long tmux history is replayed as one output larger than the old 8 MiB inbox: the attachment survives it.
    func testALongHistoryReplayKeepsTheAttachment() async throws {
        let feed = ControlledFeed()
        let presence = TerminalPresence(feed: feed, grid: (columns: 80, rows: 24), configuration: TerminalConfiguration())
        presence.start()
        let replay = Data(String(repeating: "00012345 lorem ipsum dolor sit amet\r\n", count: 300_000).utf8)
        XCTAssertGreaterThan(replay.count, 10 * 1024 * 1024)
        feed.events?.yield(.output(replay))
        feed.events?.yield(.output(Data("\u{1B}[H\u{1B}[2Jlive".utf8)))
        try await TestSupport.eventually(timeout: .seconds(30)) { presence.session.frameStats().bytesFed == replay.count + 11 }
        XCTAssertNil(presence.ended)
        XCTAssertTrue(presence.attached)
        presence.stop()
    }

    /// A run of grid changes (a live window resize, a slide: a new grid every frame) reaches the feed once, at its last
    /// size, when it settles (`resizeQuiet`); a run that comes back to the size the feed has sends nothing, and a
    /// single change goes after the same short wait.
    func testARunOfGridChangesSendsItsLastSizeOnce() async throws {
        let shells = try await TestSupport.shell()
        let made = try await shells.newTab()
        let tab = try XCTUnwrap(made)
        let presence = try XCTUnwrap(shells.presences.presence(shells.presenceKey(tab.id)))
        try await TestSupport.eventually { presence.attached }
        presence.session.setGrid(columns: 80, rows: 24)
        try await Task.sleep(for: TerminalPresence.resizeQuiet * 3)
        let attached = presence.session.currentSize
        let before = AppHelper.asked.withLock { $0.count }
        func sizes() -> [TerminalFeedSize] {
            var sizes: [TerminalFeedSize] = []
            for ask in AppHelper.asked.withLock({ Array($0.dropFirst(before)) }) {
                switch ask.command {
                case .mux(.resize(let size)):
                    sizes.append(TerminalFeedSize(columns: Int(size.cols), rows: Int(size.rows)))
                case .pty(.settings(let settings)) where !sizes.isEmpty:
                    sizes[sizes.count - 1].cellWidth = Int(settings.cellWidth)
                    sizes[sizes.count - 1].cellHeight = Int(settings.cellHeight)
                default: break
                }
            }
            return sizes
        }
        for columns in 81...100 { presence.session.setGrid(columns: columns, rows: 24) }
        XCTAssertEqual(sizes(), [], "Nothing while the run goes on")
        let last = presence.session.currentSize
        XCTAssertEqual(last.columns, 100)
        try await TestSupport.eventually { !sizes().isEmpty }
        try await Task.sleep(for: TerminalPresence.resizeQuiet * 3)
        XCTAssertEqual(sizes(), [last], "Once, the last size")
        for columns in [99, 98, 100] { presence.session.setGrid(columns: columns, rows: 24) }
        try await Task.sleep(for: TerminalPresence.resizeQuiet * 3)
        XCTAssertEqual(sizes(), [last], "Back where the feed is: nothing to send")
        presence.session.setGrid(columns: attached.columns, rows: 30)
        try await TestSupport.eventually { sizes().count == 2 }
        XCTAssertEqual(sizes().last?.rows, 30)
        presence.session.setGrid(columns: attached.columns, rows: 20)
        presence.stop()
        try await Task.sleep(for: TerminalPresence.resizeQuiet * 3)
        XCTAssertEqual(sizes().count, 2, "A detached feed gets no size")
    }

    /// The Terminal segment asks for its presence on every update: an attachment that ended (the program exited, the
    /// attach failed) is not started again on the same feed, which would clear the last screen in a loop.
    func testAnEndedAttachmentIsNotRestartedByOpen() async throws {
        let feed = try await TestSupport.exitingTerminal(status: 0)
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "app:%4")
        let presence = presences.open(key, feed: feed)
        presences.retain(key)
        try await TestSupport.eventually { presence.ended != nil }
        for _ in 0..<3 { XCTAssertTrue(presences.open(key, feed: feed) === presence) }
        XCTAssertEqual(attachments(feed), 1)
        XCTAssertEqual(presence.ended, .exited(0))
        presences.close(key)
    }

    /// An event of the old attachment whose hop to the main actor was queued before a reattach (the old helper's
    /// connection failing as the new one attaches) does not end the new attachment.
    func testAStaleEventOfTheOldAttachmentDoesNotEndTheNewOne() async throws {
        let old = ControlledFeed(), new = ControlledFeed()
        let presence = TerminalPresence(feed: old, grid: (columns: 40, rows: 10), configuration: TerminalConfiguration())
        presence.start()
        old.events?.yield(.failed("connection closed"))
        // Keep the main actor busy while the old attachment's consumer reaches its hop to it.
        Self.block(seconds: 0.2)
        presence.reattach(new)
        XCTAssertTrue(presence.attached)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(presence.attached, "The old attachment's failure ended the new one")
        XCTAssertNil(presence.ended)
        new.events?.yield(.exited(0))
        try await TestSupport.eventually { !presence.attached }
        XCTAssertEqual(presence.ended, .exited(0), "The current attachment's own end still counts")
        presence.stop()
    }

    /// Blocks the calling thread (the main actor here) without suspending.
    private static func block(seconds: TimeInterval) { Thread.sleep(forTimeInterval: seconds) }

    /// A feed whose events the test sends.
    final class ControlledFeed: TerminalFeed, @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: AsyncStream<TerminalFeedEvent>.Continuation?
        var events: AsyncStream<TerminalFeedEvent>.Continuation? { lock.withLock { continuation } }
        func attach(_ size: TerminalFeedSize) -> AsyncStream<TerminalFeedEvent> {
            let (stream, continuation) = AsyncStream<TerminalFeedEvent>.makeStream()
            lock.withLock { self.continuation = continuation }
            return stream
        }
        func detach() { lock.withLock { continuation }?.finish() }
        func send(_ input: Data) {}
        func resize(_ size: TerminalFeedSize) {}
        func scroll(_ request: TerminalScrollRequest) async -> TerminalScrollResult { .failed }
    }

}

extension TerminalPresenceTests {
    func testAnEndedPlainShellIsNotReopened() async throws {
        var record = ResilienceFixture.host("plain")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        let opener = try XCTUnwrap(session.shellOpener)
        let start = AppHelper.asked.withLock { $0.count }
        let pane = try await opener.open()
        let feed = MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true)
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: record.id, node: "shell:\(System.uuid().uuidString)")
        let presence = presences.open(key, feed: feed)
        presences.retain(key)
        try await TestSupport.eventually { presence.attached }
        feed.send(Data("exit 130\n".utf8))
        try await TestSupport.eventually { presence.ended != nil }
        XCTAssertEqual(presence.ended, .exited(130))
        for _ in 0..<3 {
            XCTAssertTrue(presences.open(key, feed: MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true)) === presence)
        }
        presences.release(key)
        presences.retain(key)
        let calls = AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { $0.route == opener.route }
        XCTAssertEqual(calls.filter { if case .mux(.create) = $0.command { true } else { false } }.count, 1, "No second shell")
        XCTAssertEqual(calls.filter { if case .pty(.open) = $0.command { true } else { false } }.count, 1, "No second attachment")
        presences.close(key)
        await opener.close(pane)
    }

    /// A plain shell's presence opens nothing until it is used, opens its terminal at the session's grid, sends a later
    /// grid as a resize, and keeps the one shell for every view asking again (upstream
    /// testAPlainShellPresenceOwnsItsScrollbackAndSizesItsPTY on a real shell; its scrollback is the helper's now,
    /// spec "Pty state machine", "Protocol").
    func testAPlainShellPresenceOwnsItsScrollbackAndSizesItsPTY() async throws {
        var record = ResilienceFixture.host("plain")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let session = sessions.ordered[0]
        try await TestSupport.eventually { session.link == .connected }
        let opener = try XCTUnwrap(session.shellOpener)
        let pane = try await opener.open()
        let start = AppHelper.asked.withLock { $0.count }
        func calls() -> [Api.Command] { AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { $0.route == opener.route }.map(\.command) }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: record.id, node: "shell:\(System.uuid().uuidString)")
        let presence = presences.open(key, feed: MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true))
        XCTAssertTrue(calls().isEmpty, "nothing opened before anyone uses it")
        presences.retain(key)
        try await TestSupport.eventually { presence.attached }
        let attached = presence.session.currentSize
        let opened = try XCTUnwrap(calls().compactMap { if case .pty(.open(let params)) = $0 { params } else { nil } }.first)
        XCTAssertEqual(opened.grid.map { [Int($0.cols), Int($0.rows)] }, [attached.columns, attached.rows], "opened at the session's grid")
        presence.session.setGrid(columns: attached.columns + 10, rows: attached.rows + 5)
        let resized = presence.session.currentSize
        try await TestSupport.eventually {
            calls().contains { if case .mux(.resize(let params)) = $0 { Int(params.cols) == resized.columns && Int(params.rows) == resized.rows } else { false } }
        }
        XCTAssertTrue(presences.open(key, feed: MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true)) === presence,
                      "views asking again keep the shell")
        XCTAssertEqual(calls().filter { if case .pty(.open) = $0 { true } else { false } }.count, 1)
        presences.close(key)
        await opener.close(pane)
    }
}

extension TerminalPresenceTests {
    private func attachments(_ feed: MobilePaneFeed) -> Int {
        AppHelper.asked.withLock { $0.filter {
            guard $0.route == feed.route, case .pty(.open(let params)) = $0.command else { return false }
            return UInt64(params.pane) == feed.terminal
        }.count }
    }

    /// A terminal only a chat holds attaches hidden and at no size of its own: its pty.open names no grid, mux.show
    /// false follows it, and no mux.resize goes (a tmux window another client shares keeps its size). A view that comes
    /// to show it sends the size.
    func testAChatsHoldAttachesHiddenAndSizelessUntilAViewShowsIt() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let start = AppHelper.asked.withLock { $0.count }
        func asked() -> [Api.Command] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter { $0.route == terminal.feed.route }.map(\.command)
        }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:chat-only")
        let presence = presences.open(key, feed: terminal.feed, terminal: terminal.feed.terminal, route: terminal.feed.route)
        presences.retain(key, viewing: false)
        try await TestSupport.eventually { asked().contains { if case .mux(.show(let show)) = $0 { return !show.shown }; return false } }
        let opens = asked().compactMap { if case .pty(.open(let open)) = $0 { return open }; return nil }
        XCTAssertEqual(opens.count, 1)
        XCTAssertNil(opens.first?.grid)
        XCTAssertFalse(asked().contains { if case .mux(.resize) = $0 { return true }; return false })
        presences.retain(key)
        try await TestSupport.eventually { asked().contains { if case .mux(.resize) = $0 { return true }; return false } }
        presences.release(key)
        presences.release(key, viewing: false)
        XCTAssertFalse(presence.attached)
        presences.close(key)
    }

    /// The helper paces a pane it was last told is hidden, down to a state every 5 minutes, so what it hears last is
    /// what shows: a terminal attached for a view after a chat held it hidden says that it shows, and a view going away
    /// says nothing of a terminal another view shows by now.
    func testTheHelperHearsLastWhetherATerminalShows() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let start = AppHelper.asked.withLock { $0.count }
        func told() -> [Bool] {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.compactMap {
                guard $0.route == terminal.feed.route, case .mux(.show(let show)) = $0.command else { return nil }
                return show.shown
            }
        }
        let presences = TerminalPresences()
        let key = TerminalPresences.Key(host: UUID(), node: "native:shown-again")
        let presence = presences.open(key, feed: terminal.feed, terminal: terminal.feed.terminal, route: terminal.feed.route)
        presences.retain(key, viewing: false)
        try await TestSupport.eventually { told() == [false] && presence.current }
        // The chat let go; the view comes on screen before its terminal attaches.
        presences.release(key, viewing: false)
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.isHidden = false
        defer { window.isHidden = true }
        let first = TerminalHostView(presence: presence)
        first.frame = window.bounds
        window.addSubview(first)
        presences.retain(key)
        try await TestSupport.eventually { presence.current && told().last == true }

        let second = TerminalHostView(presence: presence)
        second.frame = window.bounds
        window.addSubview(second)
        first.removeFromSuperview()
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(told().last, true, "the second view shows it")
        second.removeFromSuperview()
        try await TestSupport.eventually { told().last == false }
        presences.release(key)
        presences.close(key)
    }

    /// States that come faster than frames of output show (a flood) take the main actor once per frame: of 200
    /// states put within one frame's interval, one hop draws the newest; an event that is not a state takes the state
    /// before it along first, so events keep their order; a state's image bytes stay with the newer states.
    func testStatesInOneFrameDrawOnceAndOtherEventsKeepTheirOrder() {
        let states = TerminalStates()
        func state(_ n: Int) -> TerminalFeedEvent { .state(Api.PtyState(lines: [Api.PtyLine(cols: 8, text: Array("\(n)".utf8))])) }
        let first = states.put(state(0))
        XCTAssertTrue(first.map { $0 <= .now } == true, "the first state is drawn at once")
        XCTAssertEqual(states.take(interval: 1.0 / 60), state(0))
        var hops = 0
        for n in 1...200 { if states.put(state(n)) != nil { hops += 1 } }
        XCTAssertEqual(hops, 1, "one hop for the frame")
        XCTAssertNil(states.put(state(201)), "still the one hop")
        XCTAssertEqual(states.take(interval: 1.0 / 60), state(201), "the newest wins")
        XCTAssertNil(states.take(interval: 1.0 / 60))
        XCTAssertNil(states.put(.attached), "not a state")
        _ = states.put(.imageState(Api.PtyState(), [Data([1]): Data([2])]))
        _ = states.put(state(300))
        guard case .imageState(let value, let blobs)? = states.take(interval: 0) else { return XCTFail("image bytes lost") }
        XCTAssertEqual(value.lines.first?.text, Array("300".utf8))
        XCTAssertEqual(blobs, [Data([1]): Data([2])])
    }

    func testStateDeadlinesRecoverFromJitterStallsAndFlushes() throws {
        let states = TerminalStates()
        let event = TerminalFeedEvent.state(Api.PtyState())
        let start = try XCTUnwrap(states.put(event))
        XCTAssertEqual(states.take(interval: 0.04, scheduledFor: start, at: start), event)
        // A 2 ms overrun on every wake must never turn into a missed frame.
        for n in 1...40 {
            let deadline = try XCTUnwrap(states.put(event))
            XCTAssertEqual(deadline, start + .milliseconds(40 * n))
            XCTAssertEqual(states.take(interval: 0.04, scheduledFor: deadline, at: deadline + .milliseconds(2)), event)
        }
        let late = try XCTUnwrap(states.put(event))
        let now = late + .milliseconds(20)
        _ = states.take(interval: 0.04, scheduledFor: late, at: now)
        let next = try XCTUnwrap(states.put(event))
        XCTAssertEqual(next, now + .milliseconds(40), "no catch-up burst after missing half a frame")
        _ = states.take(interval: 0.02, scheduledFor: next, at: next + .milliseconds(1))
        let overtaken = try XCTUnwrap(states.put(event))
        XCTAssertEqual(overtaken, next + .milliseconds(21), "a new pace starts from now")
        let flush = next + .milliseconds(5)
        XCTAssertEqual(states.take(interval: 0.02, at: flush), event)
        let after = try XCTUnwrap(states.put(event))
        XCTAssertEqual(after, flush + .milliseconds(20))
        XCTAssertNil(states.take(interval: 0.02, scheduledFor: overtaken, at: overtaken))
        XCTAssertEqual(states.take(interval: 0, scheduledFor: after, at: after), event)
        let urgent = try XCTUnwrap(states.put(event))
        XCTAssertLessThanOrEqual(urgent, .now, "input removes the wait")
    }
}
