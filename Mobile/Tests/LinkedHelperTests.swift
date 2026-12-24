import DispatchLink
import DispatchWire
import os
import XCTest
@testable import DispatchMobile

/// The helper linked into the app, started as on a device, where the top of the app's container (HOME) takes no new folder
/// (`DispatchMobileTestObserver` locks it for every case). Its cache once went there, so on every real iPhone the helper
/// ended as it started and each host failed with "LinkError error 2".
final class LinkedHelperStartTests: XCTestCase {
    func testItStartsWhereOnlyTheContainersFoldersAreWritable() async throws {
        XCTAssertThrowsError(try FileManager.default.createDirectory(atPath: NSHomeDirectory() + "/refused", withIntermediateDirectories: false),
                             "as a device refuses it")

        let (helper, ended) = try XCTUnwrap(Helper.linked())
        do { _ = try await helper.call(Api.Commands.LocalPower.self, .init(enabled: false)) } catch { XCTFail("the helper ended: \(error)") }
        await helper.close()
        let why = await ended.value
        XCTAssertNil(why)
    }

    func testALinkFailureReadsAsWords() {
        XCTAssertEqual(LinkError.lost.localizedDescription, "The helper’s connection ended before it answered.")
        XCTAssertEqual(LinkError.outcome(.error("no such file")).localizedDescription, "no such file")
    }
}

/// The helper linked into the app (helper/linked; AppHelper on the iPhone: `Helper.linked()`) opening a live host
/// over its in-process ssh: ssh.open to the host the fixture names (`TEST_RUNNER_DISPATCH_LIVE_FIXTURE=…/live.json`;
/// required for a live run), the host's helper installed from the app's bundled payload, then each family the phone uses on
/// the route ssh.open gave, as the phone's own code calls it. Every test counts only on our UDP protocol. What the case
/// reads of its world (the fixture, its files' paths) is one app I/O operation (`test.linked`), so a recorded case
/// replays without the fixture.
final class LinkedHelperTests: RecordedCase {
    struct Live: Codable {
        let host: String
        let port: UInt16
        let user: String
        let hostKey: String
        let keyFile: String
        let uid: UInt32
    }

    /// `body` on the fixture's host, opened through the linked helper once its link is on UDP (`ordinary`: with the
    /// Helper switch off, nothing started on the host, on ssh); ssh.close and the helper's stop after, also when `body`
    /// throws.
    /// The case's world: the fixture's host, the known-hosts file the in-process ssh reads, the bundled payloads' folder.
    struct World: Codable {
        let live: Live
        let known: String
        let resources: String

        var transport: Api.SshTransport {
            .swift(.init(port: live.port, user: live.user, identity: Array(live.keyFile.utf8), known: Array(known.utf8)))
        }

        /// The app's own payload, from the bundled folder's alias.
        var payload: [Api.SshPayload] { AppHelper.payload(in: URL(fileURLWithPath: resources)) }

        var scope: Api.SshDestination {
            let executable = URL(fileURLWithPath: known).deletingLastPathComponent().appendingPathComponent("executable").path
            let fingerprint = WireSHA256.hash(transport.encoded()).map { String(format: "%02x", $0) }.joined()
            return .init(executable: executable, destination: live.host, account: live.user, configurationFingerprint: fingerprint)
        }
    }

    private func onHost(ordinary: Bool = false, _ body: (AppHelper.Host) async throws -> Void) async throws {
        let world = try await TestSupport.world()
        let (live, known) = (world.live, URL(fileURLWithPath: world.known))
        // The in-process ssh trusts the host key a known-hosts file names (helper/ssh, until the app answers on the link);
        // a replay runs no ssh.
        if !AppReplay.replaying { try "[\(live.host)]:\(live.port) \(live.hostKey)\n".write(to: known, atomically: true, encoding: .utf8) }
        defer { try? FileManager.default.removeItem(at: known.deletingLastPathComponent()) }
        let clock = ContinuousClock(), begun = clock.now
        let permission = Api.PermissionDecision(capabilities: ordinary ? [] : HelperGrant.capabilities)
        // The same selected grant as the phone's driver: the host's switches, all on for this fixture.
        let host = try await AppHelper.shared.open(.init(destination: live.host, transport: world.transport, payload: world.payload, permission: permission, scope: world.scope,
                                                       client: System.uuid().uuidString, plain: ordinary))
        let opened = clock.now
        do {
            guard !ordinary else {
                XCTAssertNil(host.host, "an ordinary host says no helper identity")
                try await body(host)
                try await AppReplay.retire {
                    try await TestSupport.close(host)
                    await AppHelper.shared.stop()
                }
                return
            }
            XCTAssertEqual(host.host?.account?.uid, live.uid)
            // The host's link counts only on our UDP protocol (ssh.open's default): it leaves ssh's channel once datagrams
            // went both ways, or stays on the channel when none did (relay.rs FALLBACK). local.links says which.
            let route = host.route
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "the host's link stayed on ssh's channel") { try await Self.link(route)?.udp == true }
            print("LINKED open \(opened - begun), udp \(clock.now - opened) after, key \(URL(fileURLWithPath: live.keyFile).lastPathComponent)")
            try await body(host)
            let used = try await Self.link(route)
            print("LINKED link \(String(describing: used))")
            XCTAssertEqual(used?.udp, true)
            XCTAssertGreaterThan(used?.received ?? 0, 0)
        } catch {
            let failure = error as NSError
            FileHandle.standardError.write(Data("IOS onHost body/link failed: \(failure.domain) code=\(failure.code) replay=\(AppReplay.replaying)\n".utf8))
            await AppReplay.retire {
                try? await TestSupport.close(host)
                await AppHelper.shared.stop()
            }
            throw error
        }
        try await AppReplay.retire {
            try await TestSupport.close(host)
            await AppHelper.shared.stop()
        }
    }

    private static func link(_ route: UInt64) async throws -> Api.LocalLink? {
        try await AppHelper.call(Api.Commands.LocalLinks.self, .init(debug: true)).links.first { $0.route == route }
    }

    /// The newest of `values` that `map` takes, once one satisfies `done` (within 20 s; else the newest, or none).
    private static func newest<V: Sendable, T: Sendable>(_ values: AsyncStream<V>, _ map: @escaping @Sendable (V) -> T?,
                                                        until done: @escaping @Sendable (T) -> Bool) async -> T? {
        let seen = OSAllocatedUnfairLock<T?>(initialState: nil)
        let reading = Task { for await value in values { if let value = map(value) { seen.withLock { $0 = value } } } }
        defer { reading.cancel() }
        try? await TestSupport.eventually(timeout: .seconds(20)) { seen.withLock { $0.map(done) ?? false } }
        return seen.withLock { $0 }
    }

    func testLinkedHelperCanRotateWithinACase() async throws {
        let first = try await AppHelper.call(Api.Commands.LocalLinks.self, .init(debug: true))
        let wasRunning = await AppHelper.shared.running()
        XCTAssertTrue(wasRunning)
        await AppHelper.shared.stop(rotate: true)
        let stopped = await AppHelper.shared.running()
        XCTAssertFalse(stopped)
        let second = try await AppHelper.call(Api.Commands.LocalLinks.self, .init(debug: true))
        XCTAssertEqual(first.links.map(\.route), second.links.map(\.route))
        let restarted = await AppHelper.shared.running()
        XCTAssertTrue(restarted)
        await AppHelper.shared.stop()
        let closed = await AppHelper.shared.running()
        XCTAssertFalse(closed)
    }

    func testOpensTheHostThroughTheLinkedHelper() async throws {
        try await onHost { host in
            let backends = try await Mux.backends(route: host.route)
            print("LINKED backends \(backends)")
            XCTAssertEqual(backends.backends.filter { $0.kind == .native }.map(\.external), [false])
        }
    }

    /// A pane made on the host's own backend appears in its tree, and the phone's pane feed draws what typing into it
    /// shows: the helper parses the program's output, the phone only draws the state it sends.
    func testAHostPaneIsInItsTreeAndDrawsWhatIsTyped() async throws {
        try await onHost { host in
            let backends = try await Mux.backends(route: host.route)
            let native = try XCTUnwrap(backends.backends.first { $0.kind == .native && !$0.external })
            // The backend's tree, as the phone's workspace follows it (a create names a node of an open backend): the new
            // pane in it once.
            let (trees, more) = AsyncStream<Api.MuxTree>.makeStream()
            let object = AppHelper.objects.open(route: host.route) { _, notify in
                if case .mux(.tree(let state))? = notify { more.yield(state.tree) }
                if notify == nil { more.finish() }
            }
            try await AppHelper.call(Api.Commands.MuxOpen.self, .init(object: object.id, key: .backend(.init(id: native.id))), route: host.route)
            let made = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: native.id), route: host.route)
            let panes = await Self.newest(trees, { $0.sessions.flatMap(\.windows).flatMap(\.panes).filter { $0.id == made.pane } }) { !$0.isEmpty }
            AppHelper.objects.close(object)
            _ = try await AppHelper.call(Api.Commands.MuxClose.self, .init(object: object.id), route: host.route)
            XCTAssertEqual(panes?.count, 1)
            let feed = MobilePaneFeed(route: host.route, terminal: UInt64(made.pane))
            let events = feed.attach(TerminalFeedSize(columns: 80, rows: 24))
            defer { feed.detach() }
            feed.send(Data("echo linked $((6 * 7))\n".utf8))
            let shown = await Self.newest(events, { event -> [String]? in
                guard case .state(let state) = event else { return nil }
                return state.lines.map { String(decoding: $0.text, as: UTF8.self).trimmingCharacters(in: .whitespaces) }
            }) { $0.contains("linked 42") }
            XCTAssertTrue(shown?.contains("linked 42") == true, "\(String(describing: shown))")
        }
    }

    /// files.read on the host's route: the host's file, as text, from the leased copy in this helper's cache. The
    /// fixture's host is this Mac (no /etc/hostname): the case writes the file it reads.
    func testReadsAHostFileAsText() async throws {
        let path = "/tmp/dt-journal/ios/host-file-" + System.uuid().uuidString
        _ = try await AppReplay.call("test.host-file.write", path) {
            try FileManager.default.createDirectory(atPath: "/tmp/dt-journal/ios", withIntermediateDirectories: true)
            try "linked text λ\n".write(toFile: path, atomically: true, encoding: .utf8)
            return AppReplay.Nothing()
        }
        defer { try? FileManager.default.removeItem(atPath: path) }
        try await onHost { host in
            let text = try await MobileParts.text(path, route: host.route)
            XCTAssertEqual(text, "linked text λ\n")
        }
    }

    /// stats.get: the host's stats part sends its sample unasked after it; nothing on the phone samples.
    func testStatsComeFromTheHost() async throws {
        try await onHost { host in
            let pushed = try await Stats.next(route: host.route)
            let memory = try XCTUnwrap(pushed.sample?.memory)
            XCTAssertGreaterThan(memory.total, 0)
            XCTAssertLessThanOrEqual(memory.used, memory.total)
        }
    }

    /// chat.open's list on the host's route, as the phone's conversations list asks it: the host has none yet.
    func testTheHostsChatList() async throws {
        try await onHost { host in
            let chats = try await MobileParts.chats(host.route)
            XCTAssertEqual(chats, [])
        }
    }

    /// A plain host's shell (the Helper switch off): a pane the app's helper serves itself on the host's ordinary route
    /// (`RouteShellOpener`), drawn and typed into through the phone's pane feed. It takes the attach's size, then later
    /// sizes, in order with what is typed (ported from PlainShellFeedTests: the PTY opens at the attach size; input and
    /// sizes reach the shell in order).
    func testAPlainHostsShellTakesItsSizesAndWhatIsTyped() async throws {
        try await onHost(ordinary: true) { host in
            let (opener, pane) = try await Self.shell(host)
            let feed = MobilePaneFeed(route: host.route, terminal: UInt64(pane))
            let seen = Self.reading(feed.attach(TerminalFeedSize(columns: 100, rows: 30)))
            defer { feed.detach() }
            feed.send(Data("stty size; echo plain $((6 * 7))\n".utf8))
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(seen.screen())") { seen.screen().contains("30 100") && seen.screen().contains("plain 42") }
            feed.resize(TerminalFeedSize(columns: 90, rows: 20))
            feed.send(Data("stty size\n".utf8))
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(seen.screen())") { seen.screen().contains("20 90") }
            await opener.close(pane)
        }
    }

    /// A plain shell's program ends with its status, which ends the attachment (the tab's "Exited with status 3" card;
    /// ported from PlainShellFeedTests: the shell's end is the attachment's, with its status).
    func testAPlainShellsExitEndsItsAttachmentWithItsStatus() async throws {
        try await onHost(ordinary: true) { host in
            let (_, pane) = try await Self.shell(host)
            let feed = MobilePaneFeed(route: host.route, terminal: UInt64(pane))
            let seen = Self.reading(feed.attach(TerminalFeedSize(columns: 80, rows: 24)))
            feed.send(Data("exit 3\n".utf8))
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(seen.events())") { seen.finished() }
            XCTAssertEqual(seen.events().last, .exited(3))
        }
    }

    /// Closing a plain shell's tab ends the shell: nothing on the host keeps it (ported from PlainShellFeedTests: a
    /// plain shell's detach closed its channel).
    func testClosingAPlainShellEndsIt() async throws {
        try await onHost(ordinary: true) { host in
            let (opener, pane) = try await Self.shell(host)
            let feed = MobilePaneFeed(route: host.route, terminal: UInt64(pane))
            let seen = Self.reading(feed.attach(TerminalFeedSize(columns: 80, rows: 24)))
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "no screen") { seen.events().contains(.attached) }
            await opener.close(pane)
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(seen.events())") { seen.finished() }
            XCTAssertEqual(seen.events().last, .exited(nil))
        }
    }

    /// A plain shell's program writing the clipboard (OSC 52): the helper's copy event reaches its feed as the text, for
    /// the presence to put on the pasteboard (ported from the plain-shell clipboard test).
    func testAPlainShellsClipboardWriteReachesItsFeed() async throws {
        try await onHost(ordinary: true) { host in
            let (opener, pane) = try await Self.shell(host)
            let feed = MobilePaneFeed(route: host.route, terminal: UInt64(pane), clipboardWrite: true)
            let seen = Self.reading(feed.attach(TerminalFeedSize(columns: 80, rows: 24)))
            defer { feed.detach() }
            let copy = Data("copied on the host".utf8).base64EncodedString()
            feed.send(Data("printf '\\033]52;c;\(copy)\\007'\n".utf8))
            try await TestSupport.eventually(timeout: .seconds(20), diagnostic: "\(seen.events())") { seen.events().contains(.clipboard(Data("copied on the host".utf8))) }
            await opener.close(pane)
        }
    }

    /// A shell on the plain host: its opener (the native backend of its route) and its pane.
    private static func shell(_ host: AppHelper.Host) async throws -> (RouteShellOpener, UInt16) {
        let backends = try await Mux.backends(route: host.route)
        let native = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        let opener = RouteShellOpener(route: host.route, backend: native.id)
        return (opener, try await opener.open())
    }

    /// A feed's events as one reader takes them, for the stream's whole life.
    private final class Seen: Sendable {
        private let state = OSAllocatedUnfairLock<(events: [TerminalFeedEvent], finished: Bool)>(initialState: ([], false))
        func add(_ event: TerminalFeedEvent?) { state.withLock { if let event { $0.events.append(event) } else { $0.finished = true } } }
        func events() -> [TerminalFeedEvent] { state.withLock { $0.events } }
        func finished() -> Bool { state.withLock { $0.finished } }
        /// The newest state's rows as text.
        func screen() -> [String] {
            let last = events().reversed().lazy.compactMap { event -> Api.PtyState? in if case .state(let s) = event { s } else { nil } }.first
            return last?.lines.map { String(decoding: $0.text, as: UTF8.self).trimmingCharacters(in: .whitespaces) } ?? []
        }
    }

    private static func reading(_ events: AsyncStream<TerminalFeedEvent>) -> Seen {
        let seen = Seen()
        Task { for await event in events { seen.add(event) }; seen.add(nil) }
        return seen
    }
}
