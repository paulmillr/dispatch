import DispatchWire
import Foundation
import os
import XCTest
@testable import DispatchMobile

@MainActor
final class HelperTerminalFeedTests: RecordedCase {
    private func events(_ stream: AsyncStream<TerminalFeedEvent>, count: Int) async -> [TerminalFeedEvent] {
        var out: [TerminalFeedEvent] = []
        for await event in stream {
            out.append(event)
            if out.count == count { break }
        }
        return out
    }

    /// The real host supplies parsed state instead of upstream's old-wire terminal.output notifications.
    fileprivate final class Seen: Sendable {
        private let value = OSAllocatedUnfairLock<(events: [TerminalFeedEvent], ended: Bool)>(initialState: ([], false))
        func append(_ event: TerminalFeedEvent?) {
            value.withLock { if let event { $0.events.append(event) } else { $0.ended = true } }
        }
        var events: [TerminalFeedEvent] { value.withLock { $0.events } }
        var ended: Bool { value.withLock { $0.ended } }
        var state: Api.PtyState? {
            events.reversed().compactMap { if case .state(let state) = $0 { state } else { nil } }.first
        }
        var text: String { state?.lines.map { String(decoding: $0.text, as: UTF8.self) }.joined(separator: "\n") ?? "" }
    }

    private func reading(_ stream: AsyncStream<TerminalFeedEvent>) -> Seen {
        let seen = Seen()
        Task { for await event in stream { seen.append(event) }; seen.append(nil) }
        return seen
    }

    private func opened(_ terminal: TestSupport.Terminal) -> [Api.PtyOpenParams] {
        AppHelper.asked.withLock { Array($0.dropFirst(terminal.start)) }.compactMap {
            guard $0.route == terminal.feed.route, case .pty(.open(let params)) = $0.command,
                  UInt64(params.pane) == terminal.feed.terminal else { return nil }
            return params
        }
    }

    private func inputs(_ terminal: TestSupport.Terminal) -> [Api.PtySendParams] {
        let objects = Set(opened(terminal).map(\.object))
        return AppHelper.asked.withLock { Array($0.dropFirst(terminal.start)) }.compactMap {
            guard $0.route == terminal.feed.route, case .pty(.send(let params)) = $0.command,
                  objects.contains(params.object) else { return nil }
            return params
        }
    }

    func testAttachSendsTheGridAndStreamsTheNodesUpdates() async throws {
        let terminal = try await TestSupport.fixtureTerminal(exitWithProgram: true)
        let other = try await TestSupport.fixtureTerminal(route: terminal.feed.route)
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 50, rows: 30, cellWidth: 22, cellHeight: 48)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) && seen.state?.cols == 50 && seen.state?.rows == 30 }
        let attach = try XCTUnwrap(opened(terminal).first)
        XCTAssertEqual(UInt64(attach.pane), feed.terminal)
        XCTAssertEqual(attach.grid, Api.PtyGrid(cols: 50, rows: 30))
        try await terminal.output(Data("hello".utf8))
        try await TestSupport.eventually { seen.text.contains("hello") }
        try await other.output(Data("other".utf8))
        try await terminal.output(Data(" world".utf8))
        try await TestSupport.eventually { seen.text.contains("hello world") }
        XCTAssertFalse(seen.text.contains("other"), "Only the attached node's state reaches its feed")
        XCTAssertFalse(feed.clipboardWrite, "Remote clipboard notifications are denied on the phone")
        try await terminal.exit()
        try await TestSupport.eventually { seen.ended }
        XCTAssertEqual(seen.events.last, .exited(0))
    }

    /// A paused real helper holds pty.open; no synthetic attach notification or reply is injected.
    func testInputWaitsForTheAttachToBeConfirmed() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 80, rows: 24)))
        defer { feed.detach() }
        feed.send(Data("ls\r".utf8))
        try await TestSupport.eventually { self.opened(terminal).count == 1 }
        XCTAssertTrue(inputs(terminal).isEmpty, "Held until the attach is confirmed")
        XCTAssertFalse(seen.events.contains(.attached))
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { try await terminal.input() == Data("ls\r".utf8) }
        XCTAssertEqual(inputs(terminal).map { Data($0.bytes) }, [Data("ls\r".utf8)])
        XCTAssertTrue(seen.events.contains(.attached))
    }

    func testDetachCancelsTheObserverAndDropsQueuedWork() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 80, rows: 24)))
        feed.send(Data("x".utf8))
        try await TestSupport.eventually { self.opened(terminal).count == 1 }
        let first = try XCTUnwrap(opened(terminal).first)
        feed.send(Data("dropped".utf8))
        feed.detach()
        try await TestSupport.eventually { seen.ended }
        XCTAssertTrue(seen.ended, "Detaching finishes the attachment's events")
        feed.send(Data("after".utf8))
        try await TestSupport.ask("fixture-helper", text: "resume")
        await AppReplay.drain(final: false)
        XCTAssertTrue(inputs(terminal).isEmpty, "Queued work is never sent after detaching")
        let written = try await terminal.input()
        XCTAssertEqual(written, Data())
        XCTAssertTrue(AppHelper.asked.withLock { requests in requests.contains {
            if $0.route == feed.route, case .pty(.close(let params)) = $0.command { return params.object == first.object }
            return false
        } }, "The attach observer is cancelled; the session keeps running")
        let again = reading(feed.attach(.init(columns: 80, rows: 24)))
        defer { feed.detach() }
        try await TestSupport.eventually { again.events.contains(.attached) }
        XCTAssertEqual(opened(terminal).count, 2)
        XCTAssertNotEqual(opened(terminal).last?.object, first.object)
    }

    func testFailedAttachEndsTheStream() async throws {
        let host = try await TestSupport.open()
        let feed = MobilePaneFeed(route: host.route, terminal: UInt64(UInt16.max))
        let seen = reading(feed.attach(.init(columns: 80, rows: 24)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.ended }
        // The real helper's missing-pane refusal replaces upstream's scripted "Terminal is gone." reply; unknown IDs fail its ownership check.
        XCTAssertEqual(seen.events, [.failed("this pty request is outside the owned login")])
    }

    func testScriptedFeedRecordsAndEchoes() async throws {
        let feed = ScriptedTerminalFeed([.output(Data(repeating: 0x41, count: 10)), .attached], options: .init(chunk: 4, echo: true))
        let stream = feed.attach(TerminalFeedSize(columns: 10, rows: 5))
        let first = await events(stream, count: 4)
        XCTAssertEqual(first, [.output(Data(repeating: 0x41, count: 4)), .output(Data(repeating: 0x41, count: 4)),
                               .output(Data(repeating: 0x41, count: 2)), .attached])
        feed.send(Data("ab\u{7F}\r".utf8))
        let echo = await events(stream, count: 1)
        XCTAssertEqual(echo, [.output(Data("ab\u{8} \u{8}\r\n".utf8) + Data(feed.options.prompt.utf8))])
        feed.resize(TerminalFeedSize(columns: 20, rows: 5))
        XCTAssertEqual(feed.record.resizes, [TerminalFeedSize(columns: 20, rows: 5)])
        XCTAssertEqual(feed.record.sent, Data("ab\u{7F}\r".utf8))
    }
    /// The new protocol pipelines ordered input (mosh.md, keystrokes), rather than waiting a round trip per key.
    func testInputIsOrderedAndBatchedWhileACallIsInFlight() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 80, rows: 24)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        for text in ["a", "b", "c", "\r"] { feed.send(Data(text.utf8)) }
        try await TestSupport.eventually { self.inputs(terminal).count == 4 }
        XCTAssertEqual(inputs(terminal).map { Data($0.bytes) }, ["a", "b", "c", "\r"].map { Data($0.utf8) })
        let waiting = try await terminal.input()
        XCTAssertEqual(waiting, Data(), "The real remote helper is stopped, so none has reached the program")
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { try await terminal.input() == Data("abc\r".utf8) }
        XCTAssertEqual(inputs(terminal).reduce(into: Data()) { $0.append(contentsOf: $1.bytes) }, Data("abc\r".utf8))
    }

    /// Resize is last-one-wins state (mosh.md:418), not upstream's old in-flight RPC batching policy.
    func testResizesCollapseToTheLatestGrid() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 80, rows: 24)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        try await TestSupport.ask("fixture-helper", text: "pause")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        for size in [TerminalFeedSize(columns: 50, rows: 40, cellWidth: 21, cellHeight: 45),
                     TerminalFeedSize(columns: 90, rows: 20),
                     TerminalFeedSize(columns: 50, rows: 22, cellWidth: 21, cellHeight: 45)] { feed.resize(size) }
        try await TestSupport.eventually { terminal.sizes.last == .init(columns: 50, rows: 22, cellWidth: 21, cellHeight: 45) }
        try await TestSupport.ask("fixture-helper", text: "resume")
        try await TestSupport.eventually { seen.state?.cols == 50 && seen.state?.rows == 22 }
        XCTAssertEqual(seen.state?.cols, 50)
        XCTAssertEqual(seen.state?.rows, 22)
        XCTAssertEqual(terminal.sizes.last, .init(columns: 50, rows: 22, cellWidth: 21, cellHeight: 45))
    }

}



/// Plain SSH has no app-owned transport/parser: shells are real panes on its ordinary helper route (mosh.md:261).
@MainActor
final class PlainShellFeedTests: RecordedCase {
    func testALostShellExitsWithoutAStatus() async throws {
        var record = ResilienceFixture.host("plain")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let host = try XCTUnwrap(sessions.ordered.first)
        try await TestSupport.eventually { host.link == .connected && host.shellOpener != nil }
        let shells = host.shells
        defer { shells.closeAll() }
        let made = try await shells.newTab()
        let tab = try XCTUnwrap(made)
        let presence = try XCTUnwrap(shells.presences.presence(shells.presenceKey(tab.id)))
        try await TestSupport.eventually { presence.attached }
        // A per-pane acknowledgement waits for its setup, without draining the host's continuing background work.
        let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        try await feed.sendConfirmed(Data())
        let before = AppHelper.asked.withLock { $0.count }
        await host.disconnect().value
        // The tab now owns the lifetime upstream's PlainShellFeed owned; its ended card retains the nil status.
        XCTAssertEqual(shells.tab(tab.id)?.state, .ended(nil))
        XCTAssertFalse(presence.attached, "An ended shell is detached by its owner, not left to its view")
        XCTAssertNil(host.shellOpener)
        let another = try await shells.newTab()
        XCTAssertNil(another, "The lost connection cannot open another shell")
        XCTAssertFalse(AppHelper.asked.withLock { requests in requests.dropFirst(before).contains {
            if case .mux(.create) = $0.command { return true }
            return false
        } })
    }
    /// mosh.md:184-190,261 moves upstream's app-owned scrollback into the helper; clipboard hints stay the same.
    func testScrollIsAppOwnedAndThePresenceHintsFollow() async throws {
        var record = ResilienceFixture.host("plain")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let host = try XCTUnwrap(sessions.ordered.first)
        try await TestSupport.eventually { host.link == .connected && host.shellOpener != nil }
        let opener = try XCTUnwrap(host.shellOpener)
        let pane = try await opener.open()
        let feed = MobilePaneFeed(route: opener.route, terminal: UInt64(pane), clipboardWrite: true)
        let state = OSAllocatedUnfairLock<Api.PtyState?>(initialState: nil)
        let events = feed.attach(.init(columns: 40, rows: 6))
        let reading = Task {
            for await event in events { if case .state(let value) = event { state.withLock { $0 = value } } }
        }
        defer { feed.detach(); reading.cancel() }
        try await TestSupport.eventually { state.withLock { $0?.cols == 40 && $0?.rows == 6 } }
        feed.send(Data("i=0; while [ \"$i\" -lt 25 ]; do printf 'line-%02d\n' \"$i\"; i=$((i+1)); done\n".utf8))
        try await TestSupport.eventually {
            state.withLock { value in
                guard let value else { return false }
                return value.historyEnd > value.historyStart && value.lines.contains { String(decoding: $0.text, as: UTF8.self).contains("line-24") }
            }
        }
        let result = await feed.scroll(TerminalScrollRequest(lines: 3))
        XCTAssertEqual(result, .server, "The helper owns history; the phone receives its state instead of parsing bytes")
        try await TestSupport.eventually { state.withLock { $0?.top != nil } }
        XCTAssertTrue(feed.clipboardWrite)
        let helperLike = MobilePaneFeed(route: opener.route, terminal: UInt64(pane))
        XCTAssertEqual(helperLike.scrollback, .unknown, "Other feeds keep asking the topology")
        XCTAssertFalse(helperLike.clipboardWrite, "Other feeds never write the pasteboard")
        await opener.close(pane)
    }

    private func connectedPlain() async throws -> HostSession {
        var record = ResilienceFixture.host("plain")
        record.helper = false
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let host = try XCTUnwrap(sessions.ordered.first)
        try await TestSupport.eventually { host.link == .connected && host.shellOpener != nil }
        return host
    }

    private func observe(_ stream: AsyncStream<TerminalFeedEvent>) -> HelperTerminalFeedTests.Seen {
        let seen = HelperTerminalFeedTests.Seen()
        Task { for await event in stream { seen.append(event) }; seen.append(nil) }
        return seen
    }

    /// A plain shell's tab owns its lifetime now; closing that owner ends the real channel and refuses redisplay.
    func testDetachClosesTheShellAndAReattachIsRefused() async throws {
        let host = try await connectedPlain()
        let shells = host.shells
        defer { shells.closeAll() }
        let first = AppHelper.asked.withLock { $0.count }
        let made = try await shells.newTab()
        let tab = try XCTUnwrap(made)
        let key = shells.presenceKey(tab.id)
        let presence = try XCTUnwrap(shells.presences.presence(key))
        let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        try await TestSupport.eventually { presence.attached }
        try await feed.sendConfirmed(Data())
        // A second real view observes the channel's end after its owning tab detached.
        let witness = MobilePaneFeed(route: feed.route, terminal: feed.terminal)
        let seen = observe(witness.attach(.init(columns: 80, rows: 24)))
        defer { witness.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        try await witness.sendConfirmed(Data())
        shells.close(tab.id)
        try await TestSupport.eventually { seen.ended }
        XCTAssertEqual(seen.events.last, .exited(nil))
        XCTAssertNil(shells.tab(tab.id))
        XCTAssertNil(shells.presences.presence(key))
        XCTAssertFalse(presence.attached)
        let sent = AppHelper.asked.withLock { $0.count }
        feed.send(Data("late".utf8))
        shells.presences.retain(key)
        XCTAssertNil(shells.presences.presence(key), "A closed shell cannot be attached again")
        let requests = AppHelper.asked.withLock { Array($0.dropFirst(first)) }
        XCTAssertEqual(requests.filter { if case .mux(.create) = $0.command { true } else { false } }.count, 1, "No second shell")
        XCTAssertFalse(AppHelper.asked.withLock { requests in requests.dropFirst(sent).contains {
            if case .pty(.send) = $0.command { return true }; return false
        } }, "Nothing is written after the detach")
    }

    func testAReattachAfterTheShellExitedIsRefused() async throws {
        let host = try await connectedPlain()
        let shells = host.shells
        defer { shells.closeAll() }
        let first = AppHelper.asked.withLock { $0.count }
        let made = try await shells.newTab()
        let tab = try XCTUnwrap(made)
        let key = shells.presenceKey(tab.id)
        let presence = try XCTUnwrap(shells.presences.presence(key))
        let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        try await TestSupport.eventually { presence.attached }
        try await feed.sendConfirmed(Data("exit 0\n".utf8))
        try await TestSupport.eventually { shells.tab(tab.id)?.state == .ended(0) }
        XCTAssertEqual(presence.ended, .exited(0))
        let again = shells.presences.open(key, feed: MobilePaneFeed(route: feed.route, terminal: feed.terminal))
        XCTAssertTrue(again === presence)
        shells.presences.release(key)
        shells.presences.retain(key)
        XCTAssertEqual(presence.ended, .exited(0), "The ended card remains instead of opening another shell")
        let requests = AppHelper.asked.withLock { Array($0.dropFirst(first)) }
        XCTAssertEqual(requests.filter { if case .mux(.create) = $0.command { true } else { false } }.count, 1, "No second shell")
        XCTAssertEqual(requests.filter { if case .pty(.open) = $0.command { true } else { false } }.count, 1, "No second attachment")
    }

}

@preconcurrency import Term

extension HelperTerminalFeedTests {
    /// Upstream applies the configured cursor default at the terminal owner, including updates without reattach.
    func testConfiguredCursorDefaultsReachTheProgramWithoutReattaching() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 40, rows: 10)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        var config = Config()
        for (color, reply) in [(RGB(r: 0x12, g: 0x34, b: 0x56), "1212/3434/5656"),
                               (RGB(r: 0xab, g: 0xcd, b: 0xef), "abab/cdcd/efef")] {
            config.cursorColor = .color(color)
            feed.configure(config)
            try await feed.sendConfirmed(Data())
            try await terminal.output(Data("\u{1b}]12;?\u{1b}\\".utf8))
            try await TestSupport.eventually {
                String(decoding: try await terminal.input(), as: UTF8.self).contains("\u{1b}]12;rgb:" + reply)
            }
        }
        XCTAssertEqual(opened(terminal).count, 1, "Changing defaults never replaces the pane")
    }

    /// Checksum reports are opt-in, and a settings change must reach the running helper-owned terminal.
    func testChecksumPolicyChangesWithoutReattaching() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 40, rows: 10)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        var config = Config()
        for enabled in [false, true, false] {
            config.checksumReports = enabled
            feed.configure(config)
            try await feed.sendConfirmed(Data())
            let before = try await terminal.input().count
            try await terminal.output(Data("\u{1b}[3;1;1;1;1;5*y\u{1b}[5n".utf8))
            try await TestSupport.eventually {
                let reply = try await terminal.input()
                return reply.count > before && String(decoding: reply.dropFirst(before), as: UTF8.self).hasSuffix("\u{1b}[0n")
            }
            let reply = String(decoding: try await terminal.input().dropFirst(before), as: UTF8.self)
            XCTAssertEqual(reply.contains("\u{1b}P3!~"), enabled)
        }
        XCTAssertEqual(opened(terminal).count, 1)
    }

    /// The configured image opt-in changes live; every check is bounded by a real terminal status reply.
    func testImagePolicyChangesWithoutReattaching() async throws {
        let terminal = try await TestSupport.fixtureTerminal()
        let feed = terminal.feed
        let seen = reading(feed.attach(.init(columns: 40, rows: 10)))
        defer { feed.detach() }
        try await TestSupport.eventually { seen.events.contains(.attached) }
        var config = Config()
        for limit in [0, 3, 0, 3] {
            config.imageStorageLimitBytes = limit
            feed.configure(config)
            try await feed.sendConfirmed(Data())
            let before = try await terminal.input().count
            try await terminal.output(Data("\u{1b}_Ga=T,f=24,s=1,v=1,i=1;AAAA\u{1b}\\\u{1b}[5n".utf8))
            try await TestSupport.eventually {
                let reply = try await terminal.input()
                return reply.count > before && String(decoding: reply.dropFirst(before), as: UTF8.self).hasSuffix("\u{1b}[0n")
            }
            let reply = String(decoding: try await terminal.input().dropFirst(before), as: UTF8.self)
            XCTAssertEqual(reply, (limit == 0 ? "" : "\u{1b}_Gi=1;OK\u{1b}\\") + "\u{1b}[0n")
        }
        XCTAssertEqual(opened(terminal).count, 1)
    }
}
