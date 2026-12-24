import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import XCTest
@testable import DispatchMobile

/// Open in Terminal (docs/ios.md, Files): the actual fixture program's screen and modes come through the helper;
/// its raw stdin records the cd only after the pane is current, while cancellation and a refused attach send nothing.
@MainActor
final class FilesTerminalTypingTests: RecordedCase {
    private final class Sent {
        var bytes: [Data] = []
        var during: (@MainActor () async -> Void)?
    }

    @MainActor private final class Fixture {
        let terminal: TestSupport.Terminal
        let presences: TerminalPresences
        let key: TerminalPresences.Key
        let presence: TerminalPresence

        init() async throws {
            let terminal = try await TestSupport.fixtureTerminal()
            let presences = TerminalPresences()
            let key = TerminalPresences.Key(host: System.uuid(), node: "native:files-typing")
            self.terminal = terminal
            self.presences = presences
            self.key = key
            presence = presences.open(key, feed: terminal.feed, terminal: terminal.feed.terminal,
                                      route: terminal.feed.route)
        }

        /// Only the actual child writes these modes. A unique screen marker proves this output reached the helper,
        /// and an attached consumer has received that mode before a test invokes typing against its current screen.
        func output(_ text: String) async throws {
            let marker = System.uuid().uuidString
            let alternate = text.contains("\u{1B}[?1049h"), bracketed = text.contains("\u{1B}[?2004h")
            let bytes = Data(("\u{1B}c" + text + "\r\n" + marker).utf8)
            let observer = MobilePaneFeed(route: terminal.feed.route, terminal: terminal.feed.terminal)
            let events = observer.attach(TerminalFeedSize(columns: 80, rows: 24))
            defer { observer.detach() }
            var received = false
            let reading = Task { @MainActor in
                for await event in events {
                    guard case .state(let state) = event else { continue }
                    received = state.flags.alt == alternate && state.bracketedPaste == bracketed && state.lines.contains {
                        String(decoding: $0.text, as: UTF8.self).contains(marker)
                    }
                }
            }
            defer { reading.cancel() }
            try await terminal.output(bytes)
            try await TestSupport.eventually { received }
            if presence.attached {
                try await TestSupport.eventually {
                    self.presence.current && self.presence.filesTypingState.alternate == alternate
                        && self.presence.filesTypingState.bracketed == bracketed
                }
            }
        }

        func attached() async throws {
            presences.retain(key)
            try await TestSupport.eventually { self.presence.current }
        }
    }

    private func fixture() async throws -> Fixture {
        let fixture = try await Fixture()
        addTeardownBlock { @MainActor in fixture.presences.close(fixture.key) }
        return fixture
    }

    private func type(_ fixture: Fixture, _ sent: Sent, ready: Bool = true,
                      timeout: Duration = .seconds(5)) async -> String? {
        await FilesTerminalTyping.type("/Users/sam/src/web", into: fixture.presence, ready: { ready }, send: { bytes in
            if let during = sent.during { await during() }
            let before = sent.bytes.reduce(0) { $0 + $1.count }
            try await fixture.terminal.feed.sendConfirmed(bytes)
            var actual = Data()
            try await TestSupport.eventually {
                actual = try await fixture.terminal.input()
                return actual.count >= before + bytes.count
            }
            sent.bytes.append(Data(actual.dropFirst(before)))
        }, timeout: timeout)
    }


    func testTypesOnceTheScreenIsTheServers() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        let sent = Sent()
        let result = await type(f, sent)
        XCTAssertNil(result)
        XCTAssertEqual(sent.bytes, [FilesAsk.typing("/Users/sam/src/web", bracketed: false, shell: nil)!])
    }

    /// A real pane that the phone has not shown supplies no current screen to type against.
    func testNoScreenFromTheServerTypesNothing() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        let sent = Sent()
        let result = await type(f, sent, timeout: .milliseconds(300))
        XCTAssertEqual(result, FilesTerminalTyping.stale)
        XCTAssertTrue(sent.bytes.isEmpty)
        XCTAssertFalse(f.presence.current)
    }

    func testAStalePresenceIsReadAgainBeforeTyping() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        try await TestSupport.eventually { f.presence.current }
        f.presences.release(f.key)
        XCTAssertFalse(f.presence.attached)
        XCTAssertFalse(f.presence.current, "Detached: an old screen")
        XCTAssertFalse(f.presence.filesTypingState.alternate, "What the old screen claims")
        f.presences.retain(f.key)
        try await f.output("\u{1B}[?1049h~ vim")
        let sent = Sent()
        let result = await type(f, sent)
        XCTAssertEqual(result, FilesTerminalTyping.busy, "The server's screen is vim's")
        XCTAssertTrue(sent.bytes.isEmpty)
    }

    func testAFullScreenProgramOrAnotherProgramRefuses() async throws {
        let f = try await fixture()
        try await f.output("\u{1B}[?1049h")
        try await f.attached()
        let sent = Sent()
        let alternate = await type(f, sent)
        XCTAssertEqual(alternate, FilesTerminalTyping.busy)
        try await f.output("\u{1B}[?1049l$ ")
        try await TestSupport.eventually { f.presence.current && !f.presence.filesTypingState.alternate }
        let other = await type(f, sent, ready: false)
        XCTAssertEqual(other, FilesTerminalTyping.busy)
        XCTAssertTrue(sent.bytes.isEmpty)
    }

    func testBracketedPasteAsTheShellAsks() async throws {
        let f = try await fixture()
        try await f.output("\u{1B}[?2004h$ ")
        try await f.attached()
        let sent = Sent()
        let result = await type(f, sent)
        XCTAssertNil(result)
        XCTAssertEqual(sent.bytes, [FilesAsk.typing("/Users/sam/src/web", bracketed: true, shell: nil)!])
    }

    func testTheAnswerWaitsForTheSend() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        let (gate, open) = AsyncStream<Void>.makeStream()
        let sent = Sent()
        var sending = false
        sent.during = {
            sending = true
            for await _ in gate {}
        }
        var answered = false
        let typing = Task { () -> String? in
            let result = await type(f, sent)
            answered = true
            return result
        }
        try await TestSupport.eventually { sending }
        XCTAssertFalse(answered, "Not before the helper answered")
        open.finish()
        let result = await typing.value
        XCTAssertNil(result)
        XCTAssertTrue(answered)
    }

    func testCancelledWhileWaitingTypesNothing() async throws {
        let f = try await fixture()
        let sent = Sent()
        let typing = Task { await type(f, sent) }
        await Task.yield()
        typing.cancel()
        try await f.output("$ ")
        try await f.attached()
        let result = await typing.value
        XCTAssertEqual(result, FilesTerminalTyping.stopped)
        XCTAssertTrue(sent.bytes.isEmpty)
    }

    func testAnEndedAttachmentSaysWhy() async throws {
        let f = try await fixture()
        _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: UInt16(f.terminal.feed.terminal)), route: f.terminal.feed.route)
        f.presences.retain(f.key)
        try await TestSupport.eventually { f.presence.ended != nil }
        let sent = Sent()
        let result = await type(f, sent)
        guard case .failed? = f.presence.ended else { return XCTFail("\(String(describing: f.presence.ended))") }
        XCTAssertEqual(result, FilesTerminalTyping.ended(f.presence.ended!))
        XCTAssertTrue(result?.hasPrefix("The terminal is not attached") == true, result ?? "")
        XCTAssertTrue(sent.bytes.isEmpty)
    }
}


extension FilesTerminalTypingTests {
    /// Detached output is not current; reattaching reads the program's actual latest modes. A mode change received
    /// before the input's answer is reported, while a later change cannot alter the answer already returned.
    func testAModeChangingInFlight() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        f.presences.release(f.key)
        XCTAssertFalse(f.presence.attached)
        XCTAssertFalse(f.presence.current, "The old screen is not current")
        let sent = Sent()
        let typing = Task { await type(f, sent) }
        await Task.yield()
        XCTAssertTrue(sent.bytes.isEmpty, "Nothing typed before the repaint")
        try await f.output("\u{1B}[?2004h$ ")
        // Only the typing waits for the repaint to be current: a second wait beside its own would race it.
        f.presences.retain(f.key)
        let result = await typing.value
        XCTAssertTrue(f.presence.current)
        XCTAssertNil(result)
        XCTAssertEqual(sent.bytes, [FilesAsk.typing("/Users/sam/src/web", bracketed: true, shell: nil)!])

        sent.during = {
            do { try await f.output("\u{1B}[?1049h") }
            catch { XCTFail("The real pane did not switch modes: \(error)") }
        }
        let changed = await type(f, sent)
        XCTAssertEqual(changed, FilesTerminalTyping.changed, "The switch was on the phone before the answer")

        sent.during = nil
        try await f.output("\u{1B}[?1049l$ ")
        try await TestSupport.eventually { f.presence.current && !f.presence.filesTypingState.alternate }
        let unseen = await type(f, sent)
        XCTAssertNil(unseen, "A switch after the answer is not seen")
        try await f.output("\u{1B}[?1049h")
        try await TestSupport.eventually { f.presence.filesTypingState.alternate }
        f.presences.release(f.key)
    }
}

extension FilesTerminalTypingTests {
    /// The input really reaches the helper; hold its genuine completion at the caller's send boundary. The caller
    /// still has no answer to consume, so its deadline must end the wait without submitting a second input.
    func testASendWithoutAnAnswerIsBounded() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        let (waiting, release) = AsyncStream<Void>.makeStream()
        defer { release.finish() }
        let start = AppHelper.asked.withLock { $0.count }
        let began = ContinuousClock.now
        let result = await FilesTerminalTyping.type("/w", into: f.presence, ready: { true }, send: { bytes in
            try await f.terminal.feed.sendConfirmed(bytes)
            for await _ in waiting {}
            try Task.checkCancellation()
        }, limit: .milliseconds(400))
        XCTAssertEqual(result, FilesTerminalTyping.uncertain("no answer in time"))
        XCTAssertLessThan(ContinuousClock.now - began, .seconds(3))
        let route = f.terminal.feed.route
        let inputs = AppHelper.asked.withLock { asks in asks.dropFirst(start).filter { ask in
            guard ask.route == route, case .pty(.send) = ask.command else { return false }
            return true
        } }
        XCTAssertEqual(inputs.count, 1, "Never retried")
        let actual = try await f.terminal.input()
        XCTAssertEqual(actual, FilesAsk.typing("/w", bracketed: false, shell: nil))
    }
}


extension FilesTerminalTypingTests {
    func testASendFailureIsSurfacedAndNotRetried() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        XCTAssertEqual(FilesTerminalTyping.outcome(HelperFailure(code: "io", message: "The pane is gone")),
                       FilesTerminalTyping.failed("The pane is gone"))
        XCTAssertEqual(FilesTerminalTyping.outcome(HelperFailure(code: "uncertain", message: "Input did not finish")),
                       FilesTerminalTyping.uncertain("Input did not finish"))
        XCTAssertEqual(FilesTerminalTyping.outcome(HelperFailure(code: "permission_denied", message: "")),
                       FilesTerminalTyping.failed("permission_denied"))
        XCTAssertEqual(FilesTerminalTyping.outcome(HelperFailure(code: "connection_closed", message: "Closed")),
                       FilesTerminalTyping.uncertain("Closed"))
        XCTAssertEqual(FilesTerminalTyping.outcome(CancellationError()), FilesTerminalTyping.uncertain("stopped"))
        XCTAssertTrue(FilesTerminalTyping.outcome(LinkError.malformed).hasPrefix("The cd may not have reached"))
        // A view this client has already closed is genuinely refused by the helper. The live pane's raw stdin
        // proves the failed request typed nothing; the recorded call count proves it was not retried.
        let route = f.terminal.feed.route
        let closed = AppHelper.objects.open(route: route) { _, _ in }
        _ = try await AppHelper.call(Api.Commands.PtyOpen.self,
                                     .init(object: closed.id, pane: UInt16(f.terminal.feed.terminal)),
                                     route: route, epoch: closed.epoch)
        _ = try await AppHelper.call(Api.Commands.PtyClose.self, .init(object: closed.id),
                                     route: route, epoch: closed.epoch)
        _ = AppHelper.objects.close(closed)
        let before = AppHelper.asked.withLock { $0.count }
        let result = await FilesTerminalTyping.type("/w", into: f.presence, ready: { true }) { bytes in
            _ = try await AppHelper.call(Api.Commands.PtySend.self, .init(object: closed.id, bytes: Array(bytes)),
                                         route: route, epoch: closed.epoch)
        }
        XCTAssertEqual(result, FilesTerminalTyping.failed("this pty request is outside the owned login"))
        let actual = try await f.terminal.input()
        XCTAssertTrue(actual.isEmpty)
        let sends = AppHelper.asked.withLock { asks in asks.dropFirst(before).filter { ask in
            guard ask.route == route, case .pty(.send) = ask.command else { return false }
            return true
        }.count }
        XCTAssertEqual(sends, 1)
    }
}


extension FilesTerminalTypingTests {
    /// Upstream rejected Herdr's rendered ANSI in the app. The helper now owns modes (spec261), so the
    /// composition's Herdr exclusion is checked with a real server; no old app-parser mode is fabricated.
    func testHerdrPanesAreNeverTypedInto() async throws {
        try await TestSupport.ask("herdr-fixture", text: "start")
        addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        var record = ResilienceFixture.host("fixture")
        record.multiplexer = .herdr
        let sessions = try await TestSupport.fixtureSessions([record], active: true)
        let app = ResilienceFixture.composition(sessions)
        let host = try XCTUnwrap(sessions.session(record.id))
        try await TestSupport.eventually { host.link.isConnected && host.topologyIsLive && host.following == "herdr" }
        let route = try XCTUnwrap(host.route)
        let workspace = try XCTUnwrap(app.tabs.workspace(record.id))
        try await workspace.detect(override: "herdr")
        let folder = try await TestSupport.work()
        let tab = try await workspace.createSpace(name: "files", directory: folder)
        let pane = try XCTUnwrap(tab.activePane)
        addTeardownBlock { @MainActor in
            _ = try await AppHelper.call(Api.Commands.MuxKill.self, .init(node: try XCTUnwrap(UInt16(exactly: pane.id))), route: route)
        }
        try await TestSupport.eventually {
            guard let state = host.topology?.panes[pane.id] else { return false }
            return state.foreground.count == 1 && state.foreground.contains { MobileTab.isShell($0.name) }
        }
        // Real numbered Herdr windows are also excluded by upstream atShell; the Herdr guard is not isolated.
        let before = AppHelper.asked.withLock { $0.count }
        XCTAssertNil(app.filesOpenInTerminal(tab, folder: folder))
        let sent = AppHelper.asked.withLock { asks in asks.dropFirst(before).filter {
            guard $0.route == route, case .pty(.send) = $0.command else { return false }; return true
        }.count }
        XCTAssertEqual(sent, 0, "Herdr panes are not typed into")
    }

    /// Upstream's terminals.follow hold/repaint markers are replaced by helper-owned state and a new
    /// attachment (spec126-130,261): an old shell screen cannot authorize input before the new state arrives.
    func testOutputInTransitBeforeAHoldIsNotTheRepaint() async throws {
        let f = try await fixture()
        try await f.output("$ ")
        try await f.attached()
        f.presences.release(f.key)
        XCTAssertFalse(f.presence.current)
        // Another actual view sees the new alternate screen while this presence retains its old shell screen.
        try await f.output("\u{1B}[?1049hvim, newer than the detached screen")
        XCTAssertFalse(f.presence.current)
        XCTAssertFalse(f.presence.filesTypingState.alternate, "The detached presence still has the old shell state")
        addTeardownBlock { try await TestSupport.ask("fixture-helper", text: "resume") }
        try await TestSupport.ask("fixture-helper", text: "pause")
        let before = AppHelper.asked.withLock { $0.count }
        f.presences.retain(f.key)
        let sent = Sent()
        let typing = Task { await type(f, sent) }
        defer { typing.cancel() }
        try await TestSupport.eventually {
            AppHelper.asked.withLock { asks in asks.dropFirst(before).contains {
                if case .pty(.open) = $0.command { return $0.route == f.terminal.feed.route }; return false
            } }
        }
        XCTAssertFalse(f.presence.current, "A pending attach has no fresh state")
        XCTAssertTrue(sent.bytes.isEmpty, "The cached shell screen cannot authorize typing")
        try await TestSupport.ask("fixture-helper", text: "resume")
        let refused = await typing.value
        XCTAssertEqual(refused, FilesTerminalTyping.busy, "The fresh helper state belongs to vim")
        XCTAssertTrue(sent.bytes.isEmpty)
        try await f.output("\u{1B}c\u{1B}[?1049l$ ")
        try await TestSupport.eventually { f.presence.current && !f.presence.filesTypingState.alternate }
        let accepted = await type(f, sent)
        XCTAssertNil(accepted, "The new shell state now permits the cd")
        XCTAssertEqual(sent.bytes, [FilesAsk.typing("/Users/sam/src/web", bracketed: false, shell: nil)!])
    }
}
