import XCTest
import DispatchWire
@testable import DispatchLink

#if canImport(Glibc)
import Glibc
#elseif canImport(Darwin)
import Darwin
#endif

/// What the app got: a notification with its route.
struct Noted: Equatable {
    var notify: Api.Notify
    var route: UInt64
}

/// What the app's handler was asked (a helper call with its route), and each question cancelled.
enum Asked: Equatable, Sendable {
    case got(Api.Command, UInt64)
    case cancelled
}

/// How a call failed: its LinkError, "cancelled", or nil (its result).
func failure<T>(_ result: Result<T, Error>) -> String? {
    guard case .failure(let error) = result else { return nil }
    return error is CancellationError ? "cancelled" : "\(error as! LinkError)"
}

/// The app's surface against a scripted helper: the envelopes the app writes, read whole; the helper's written back as
/// sized envelopes one byte at a time (every cut of an envelope).
final class HelperTests: XCTestCase {
    struct Peer {
        let helper: Helper
        let more: AsyncStream<[UInt8]>.Continuation
        let app: AsyncStream<[UInt8]>.Continuation
        var sent: AsyncStream<[UInt8]>.Iterator
        var written: [Api.Envelope] = []
        let note: AsyncStream<Noted>.Continuation
        let noted: AsyncStream<Noted>

        init() async {
            let (chunks, more) = AsyncStream<[UInt8]>.makeStream()
            let (sent, app) = AsyncStream<[UInt8]>.makeStream()
            (noted, note) = AsyncStream<Noted>.makeStream()
            (self.more, self.app, self.sent) = (more, app, sent.makeAsyncIterator())
            helper = Helper(chunks: chunks, send: { app.yield($0) }, stop: { more.finish() })
            await helper.onNotify { [note] in note.yield(Noted(notify: $0, route: $1)) }
        }

        /// What the app wrote up to its next call (each send is one envelope, after its size); `last`: all it wrote.
        /// Only calls are waited for (answering one needs it sent): a missing envelope fails the whole list, not hangs.
        mutating func read(last: Bool = false) async {
            if last { app.finish() }
            for _ in 0... {
                guard let envelope = await next() else { return }
                if case .call = envelope, !last { return }
            }
        }

        /// The app's next envelope (each send is one, after its size); nil: it writes no more.
        mutating func next() async -> Api.Envelope? {
            guard let bytes = await sent.next() else { return nil }
            let envelope = bytes.withUnsafeBytes { raw in
                var c = WireCursor(raw)
                return c.bytes().flatMap { Api.Envelope.decode($0) }!
            }
            written.append(envelope)
            return envelope
        }

        func write(_ envelopes: [Api.Envelope]) {
            for byte in WireWriter.encode({ w in envelopes.forEach { e in w.sized { e.write(&$0) } } }) { more.yield([byte]) }
        }

        /// Every notification the app got.
        func notified() async -> [Noted] {
            note.finish()
            var out: [Noted] = []
            for await n in noted { out.append(n) }
            return out
        }
    }

    /// Calls on two routes (results, an error, unsupported); notifications on both, and two this version does not
    /// know (a notification, an envelope variant), skipped; the helper's own call answered unsupported; a call
    /// cancelled (its late result ignored, the next call whole); then bytes that do not read: the call in flight ends
    /// malformed, later ones lost.
    /// Posts go out in the order they are made, among calls and on their numbers; a post's result is ignored (the call
    /// after it gets its own).
    /// Spec "State machines", "helper interfaces" (the link's heartbeat): a link that says what it took opts in with a heartbeat of 0,
    /// then after each chunk it took says how many of the helper's bytes it took in all; a chunk of the helper's own
    /// heartbeats only is not answered (no ping-pong), and they never reach the notification handlers.
    func testTheLinkSaysWhatItTookAfterEachChunk() async throws {
        let (chunks, more) = AsyncStream<[UInt8]>.makeStream()
        let (sent, app) = AsyncStream<[UInt8]>.makeStream()
        let (noted, note) = AsyncStream<Noted>.makeStream()
        let helper = Helper(chunks: chunks, send: { app.yield($0) }, stop: { more.finish() }, heartbeat: true)
        await helper.onNotify { note.yield(Noted(notify: $0, route: $1)) }
        let envelope = { (n: Api.Notify) in Api.Envelope.notify(Api.EnvelopeNotify(route: 0, part: n.id.part, notify: n.id.id, data: n.encoded())) }
        let chunk = { (n: Api.Notify) in WireWriter.encode { w in w.sized { envelope(n).write(&$0) } } }
        let beat = { (bytes: UInt64) in Api.Notify.ssh(.received(Api.SshReceived(bytes: bytes))) }
        let states = [1, 2].map { Api.Notify.pty(.state(Api.PtyUpdate(object: 1, version: $0))) }
        var said = sent.makeAsyncIterator()
        let next = { (bytes: [UInt8]?) -> Api.Envelope? in
            bytes?.withUnsafeBytes { raw in var c = WireCursor(raw); return c.bytes().flatMap { Api.Envelope.decode($0) } }
        }
        let first = next(await said.next())
        let taken = [chunk(states[0]), chunk(beat(9)), chunk(states[1])]
        more.yield(taken[0])
        let second = next(await said.next())
        more.yield(taken[1])
        more.yield(taken[2])
        let third = next(await said.next())
        await helper.close()
        note.finish()
        var got: [Noted] = []
        for await n in noted { got.append(n) }
        XCTAssertEqual([first, second, third], [envelope(beat(0)), envelope(beat(UInt64(taken[0].count))), envelope(beat(UInt64(taken.joined().count)))])
        XCTAssertEqual(got, states.map { Noted(notify: $0, route: 0) })
    }

    /// Any chunking of what the helper sends (every split in two, and byte by byte): once the link has handled the last
    /// envelope that is not a heartbeat, it has said it took every byte, the heartbeats around it included. A live run's
    /// hang: a heartbeat split across chunks left what followed it unsaid, so the helper kept a state flying and every
    /// result queued behind it (the app has no timed beat to make up for it).
    func testAnyChunkingIsSaidTaken() async throws {
        let envelope = { (n: Api.Notify) in Api.Envelope.notify(Api.EnvelopeNotify(route: 0, part: n.id.part, notify: n.id.id, data: n.encoded())) }
        let frame = { (n: Api.Notify) in WireWriter.encode { w in w.sized { envelope(n).write(&$0) } } }
        let beat = { (bytes: UInt64) in Api.Notify.ssh(.received(Api.SshReceived(bytes: bytes))) }
        let states = (1...3).map { Api.Notify.pty(.state(Api.PtyUpdate(object: UInt32($0), version: 1))) }
        let stream = [states[0], beat(UInt64.max), states[1], beat(0), beat(UInt64.max), states[2]].flatMap(frame)
        let chunkings = (1..<stream.count).map { [Array(stream[..<$0]), Array(stream[$0...])] } + [stream.map { [$0] }]
        var wrong: [Int: UInt64?] = [:]
        for (index, chunks) in chunkings.enumerated() {
            let (input, more) = AsyncStream<[UInt8]>.makeStream()
            let (sent, app) = AsyncStream<[UInt8]>.makeStream()
            let (noted, note) = AsyncStream<Noted>.makeStream()
            let helper = Helper(chunks: input, send: { app.yield($0) }, stop: { more.finish() }, heartbeat: true)
            await helper.onNotify { note.yield(Noted(notify: $0, route: $1)) }
            for chunk in chunks { more.yield(chunk) }
            var handled = noted.makeAsyncIterator()
            for _ in states { _ = await handled.next() }
            // On the link's own queue, after the chunk that completed the last state (its say follows it there).
            await helper.onNotify { _, _ in }
            await helper.close()
            app.finish()
            var said: UInt64?
            for await bytes in sent {
                let decoded = bytes.withUnsafeBytes { raw in var c = WireCursor(raw); return c.bytes().flatMap { Api.Envelope.decode($0) } }
                if case .notify(let n)? = decoded, case .ssh(.received(let r))? = n.data.withUnsafeBytes({ Api.Notify.read(n.part, n.notify, $0) }) { said = r.bytes }
            }
            if said != UInt64(stream.count) { wrong[index] = said }
        }
        XCTAssertEqual(wrong, [:], "chunkings whose end was not said taken (chunking: the last count said), of \(stream.count) bytes")
    }

    func testPostsKeepTheirOrderAndIgnoreTheirResults() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let seed = Api.SystemSeedParams(seed: "seed"), finish = Api.SystemFinishParams()
        await helper.post(Api.Commands.SystemSeed.self, seed)
        let finishing = Task { try await helper.call(Api.Commands.SystemFinish.self, finish) }
        await peer.read()
        await peer.read()
        peer.write([.result(Api.EnvelopeResult(route: 0, call: 1, outcome: .error("ignored"))), .result(Api.EnvelopeResult(route: 0, call: 2, outcome: .ok([])))])
        try await finishing.value
        await peer.read(last: true)
        let call = { (n: UInt64, command: Api.Command) in
            Api.Envelope.call(Api.EnvelopeCall(route: 0, call: n, part: command.id.part, command: command.id.id, params: command.encoded()))
        }
        XCTAssertEqual(peer.written, [call(1, .system(.seed(seed))), call(2, .system(.finish(finish)))])
    }

    func testEndedRouteFailsItsPendingCallsWithoutRetryingAnotherRoute() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let accepted = Task { try await helper.call(Api.Commands.MuxClose.self, .init(object: 1), route: 7) }
        await peer.read()
        let read = Task { _ = try await helper.call(Api.Commands.FilesRead.self, .init(path: [47]), route: 7) }
        await peer.read()
        let close = Task { try await helper.call(Api.Commands.MuxClose.self, .init(object: 2), route: 7) }
        await peer.read()
        let open = Task { try await helper.call(Api.Commands.MuxOpen.self, .init(object: 3, key: .backends), route: 7) }
        await peer.read()
        let write = Task { _ = try await helper.call(Api.Commands.FilesWrite.self, .init(path: [47], bytes: [1]), route: 7) }
        await peer.read()
        let other = Task { try await helper.call(Api.Commands.MuxClose.self, .init(object: 4), route: 8) }
        await peer.read()
        let ended = Api.Notify.ssh(.ended(.init(route: 7, why: "the host ended")))
        let result = { (route: UInt64, call: UInt64, outcome: Api.Outcome) in
            Api.Envelope.result(.init(route: route, call: call, outcome: outcome))
        }
        peer.write([result(7, 1, .ok([])), .notify(.init(route: 0, part: ended.id.part, notify: ended.id.id, data: ended.encoded()))]
            + (2...5).map { result(7, UInt64($0), .error("lost")) } + [result(8, 6, .ok([]))])
        try await accepted.value
        let failures = [failure(await read.result), failure(await close.result), failure(await open.result), failure(await write.result)]
        XCTAssertEqual(failures, Array(repeating: "routeEnded", count: 4))
        try await other.value
        do {
            try await helper.call(Api.Commands.MuxClose.self, .init(object: 5), route: 7)
            XCTFail("An ended route cannot admit another call")
        } catch { XCTAssertEqual(error as? LinkError, .routeEnded) }
        await helper.close()
        await peer.read(last: true)
        let routes: [UInt64] = peer.written.compactMap { if case .call(let call) = $0 { return call.route }; return nil }
        XCTAssertEqual(routes, [7, 7, 7, 7, 7, 8])
    }

    /// Upstream rejects malformed known notifications but ignores future IDs, including ones in a known part.
    func testMalformedKnownNotificationsThrowAndUnknownMethodsAreIgnored() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let first = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        peer.write([.notify(.init(route: 0, part: 99, notify: 0, data: [1])),
                    .notify(.init(route: 0, part: 2, notify: UInt16.max, data: [1])),
                    .result(.init(route: 0, call: 1, outcome: .ok([])))])
        try await first.value
        let pending = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        // A known pty.state with an unterminated varint, followed by a result so ignoring it cannot hang.
        peer.write([.notify(.init(route: 0, part: 2, notify: 0, data: [0x80])),
                    .result(.init(route: 0, call: 2, outcome: .ok([])))])
        let result = await pending.result
        XCTAssertEqual(failure(result), "malformed")
        await helper.close()
        await peer.read(last: true)
        let notified = await peer.notified()
        XCTAssertTrue(notified.isEmpty)
    }

    /// A host's notification the app cannot read ends that host's route (closed, its calls `routeEnded`, an
    /// ssh.ended heard), never the link, whose local calls and other routes go on.
    func testAnUnreadableHostNotificationEndsOnlyItsRoute() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let remote = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams(), route: 7) }
        await peer.read()
        let local = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        // A known pty.state with an unterminated varint, on host route 7.
        peer.write([.notify(.init(route: 7, part: 2, notify: 0, data: [0x80])),
                    .result(.init(route: 0, call: 2, outcome: .ok([])))])
        let ended = await remote.result
        XCTAssertEqual(failure(ended), "routeEnded")
        try await local.value
        await peer.read()
        let later = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        peer.write([.result(.init(route: 0, call: 4, outcome: .ok([])))])
        try await later.value
        await helper.close()
        await peer.read(last: true)
        let close = Api.Commands.SshClose.command(Api.SshRoute(route: 7))
        XCTAssertTrue(peer.written.contains(.call(.init(route: 0, call: 3, part: close.id.part, command: close.id.id, params: close.encoded()))),
                      "The host's route was not closed: \(peer.written)")
        let heard = Api.Notify.ssh(.ended(Api.SshEnded(route: 7, why: "The host sent a message Dispatch cannot read.")))
        let notified = await peer.notified()
        XCTAssertEqual(notified, [Noted(notify: heard, route: 0)])
    }

    func testScripted() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let open = Api.SshOpenParams(destination: "user@host")
        let route = Api.SshRoute(route: 7)
        // Over 127 bytes: its size takes two bytes, cut apart too.
        let processes = Api.Notify.stats(.processes(Api.StatsProcesses(rows: [Api.StatsProcess(pid: 1, name: String(repeating: "p", count: 300), cpu: 0.5)])))
        let ended = Api.Notify.ssh(.ended(Api.SshEnded(route: 9, why: "gone")))
        let notify = { (route: UInt64, n: Api.Notify) in
            Api.Envelope.notify(Api.EnvelopeNotify(route: route, part: n.id.part, notify: n.id.id, data: n.encoded()))
        }
        let opening = Task { try await helper.call(Api.Commands.SshOpen.self, open) }
        await peer.read()
        peer.write([notify(0, ended), .result(Api.EnvelopeResult(route: 0, call: 1, outcome: .ok(route.encoded())))])
        let opened = try await opening.value
        XCTAssertEqual(opened, route)
        let getting = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams(), route: opened.route) }
        await peer.read()
        peer.write([notify(7, processes),
                    .notify(Api.EnvelopeNotify(route: 7, part: 99, notify: 0, data: [1])),
                    .unknown(9, [1, 2]),
                    .call(Api.EnvelopeCall(route: 0, call: 5, part: 7, command: 0)),
                    .result(Api.EnvelopeResult(route: 7, call: 2, outcome: .ok([])))])
        try await getting.value
        for (n, outcome) in [(3, Api.Outcome.error("no udp")), (4, .unsupported)] {
            let failing = Task { try await helper.call(Api.Commands.UdpOpen.self, Api.UdpOpenParams()) }
            await peer.read()
            peer.write([.result(Api.EnvelopeResult(route: 0, call: UInt64(n), outcome: outcome))])
            let failed = await failing.result
            XCTAssertEqual(failure(failed), "\(LinkError.outcome(outcome))")
        }
        let cancelled = Task { try await helper.call(Api.Commands.SshClose.self, route) }
        await peer.read()
        cancelled.cancel()
        let late = await cancelled.result
        XCTAssertEqual(failure(late), "cancelled")
        peer.write([.result(Api.EnvelopeResult(route: 0, call: 5, outcome: .error("cancelled")))])
        let again = Task { try await helper.call(Api.Commands.SshOpen.self, open) }
        await peer.read()
        peer.write([.result(Api.EnvelopeResult(route: 0, call: 6, outcome: .ok(route.encoded())))])
        let reopened = try await again.value
        XCTAssertEqual(reopened, route)
        let pending = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams(), route: 7) }
        await peer.read()
        // An envelope whose variant tag is not in its shortest form.
        peer.more.yield([2, 0x80, 0x05])
        let broken = await pending.result
        let after = await Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }.result
        XCTAssertEqual([failure(broken), failure(after)], ["malformed", "lost"])
        await peer.read(last: true)
        let call = { (route: UInt64, n: UInt64, command: Api.Command) in
            Api.Envelope.call(Api.EnvelopeCall(route: route, call: n, part: command.id.part, command: command.id.id, params: command.encoded()))
        }
        XCTAssertEqual(peer.written, [
            call(0, 1, Api.Commands.SshOpen.command(open)),
            call(7, 2, Api.Commands.StatsGet.command(Api.StatsGetParams())),
            .result(Api.EnvelopeResult(route: 0, call: 5, outcome: .unsupported)),
            call(0, 3, Api.Commands.UdpOpen.command(Api.UdpOpenParams())),
            call(0, 4, Api.Commands.UdpOpen.command(Api.UdpOpenParams())),
            call(0, 5, Api.Commands.SshClose.command(route)),
            .cancel(Api.EnvelopeCancel(route: 0, call: 5)),
            call(0, 6, Api.Commands.SshOpen.command(open)),
            call(7, 7, Api.Commands.StatsGet.command(Api.StatsGetParams())),
        ])
        let noted = await peer.notified()
        XCTAssertEqual(noted, [Noted(notify: ended, route: 0), Noted(notify: processes, route: 7)])
    }

    /// The helper's calls, served: one answered with the handler's outcome; one the helper cancels (its task cancelled,
    /// nothing sent); one this version does not know (unsupported, the handler not asked); then the same call twice in
    /// flight: the link ends malformed and the question in flight is cancelled. The app's own call tells its number
    /// before it goes out.
    func testServed() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let (asked, ask) = AsyncStream<Asked>.makeStream()
        var questions = asked.makeAsyncIterator()
        let answer = Api.SshPasswordResult(password: "secret")
        await helper.serve { command, route in
            ask.yield(.got(command, route))
            guard case .ssh(.trust) = command else { return .ok(answer.encoded()) }
            // A question only cancelling ends (the helper's cancel, or the link's end); one never cancelled shows up
            // after 10 s as a second question instead.
            try? await Task.sleep(for: .seconds(10))
            ask.yield(Task.isCancelled ? .cancelled : .got(command, route))
            return .error("withdrawn")
        }
        let (numbers, number) = AsyncStream<UInt64>.makeStream()
        let open = Api.SshOpenParams(destination: "user@host")
        let opening = Task { try await helper.call(Api.Commands.SshOpen.self, open, numbered: { number.yield($0) }) }
        await peer.read()
        let call = { (route: UInt64, n: UInt64, command: Api.Command) in
            Api.Envelope.call(Api.EnvelopeCall(route: route, call: n, part: command.id.part, command: command.id.id, params: command.encoded()))
        }
        let trust = Api.Command.ssh(.trust(Api.SshTrustParams(open: 1, host: "host", port: 22, algorithm: "ssh-ed25519",
                                                              fingerprint: "SHA256:x", publicKey: "ssh-ed25519 AAAA")))
        let password = Api.Command.ssh(.password(Api.SshPasswordParams(open: 1)))
        var got: [Asked?] = []
        peer.write([call(0, 1, trust)])
        got.append(await questions.next())
        peer.write([.cancel(Api.EnvelopeCancel(route: 0, call: 1))])
        got.append(await questions.next())
        peer.write([call(0, 2, password)])
        _ = await peer.next()
        got.append(await questions.next())
        peer.write([.call(Api.EnvelopeCall(route: 0, call: 3, part: 99, command: 0, params: [1]))])
        _ = await peer.next()
        peer.write([.result(Api.EnvelopeResult(route: 0, call: 1, outcome: .ok(Api.SshRoute(route: 7).encoded())))])
        let opened = try await opening.value
        let pending = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        peer.write([call(0, 4, trust)])
        got.append(await questions.next())
        // The pending call's result after the duplicate: an ended link never reads it.
        peer.write([call(0, 4, trust), .result(Api.EnvelopeResult(route: 0, call: 2, outcome: .ok([])))])
        got.append(await questions.next())
        let broken = await pending.result
        await peer.read(last: true)
        number.finish()
        var told: [UInt64] = []
        for await n in numbers { told.append(n) }
        XCTAssertEqual(opened, Api.SshRoute(route: 7))
        XCTAssertEqual(failure(broken), "malformed")
        XCTAssertEqual(told, [1])
        XCTAssertEqual(got, [.got(trust, 0), .cancelled, .got(password, 0), .got(trust, 0), .cancelled])
        XCTAssertEqual(peer.written, [
            call(0, 1, Api.Commands.SshOpen.command(open)),
            .result(Api.EnvelopeResult(route: 0, call: 2, outcome: .ok(answer.encoded()))),
            .result(Api.EnvelopeResult(route: 0, call: 3, outcome: .unsupported)),
            call(0, 2, Api.Commands.StatsGet.command(Api.StatsGetParams())),
        ])
    }

    /// Against the real helper (`DISPATCH_HELPER`: the binary), its `local` over pipes: a call on a route not open
    /// answered with its error; closed, the link ends and later calls are lost.
    func testProcess() async throws {
        guard let binary = getenv("DISPATCH_HELPER").map({ String(cString: $0) }) else {
            throw XCTSkip("DISPATCH_HELPER (the dispatch-helper binary) is not set")
        }
        signal(SIGPIPE, SIG_IGN)
        var (input, output) = ([Int32](repeating: 0, count: 2), [Int32](repeating: 0, count: 2))
        precondition(pipe(&input) == 0 && pipe(&output) == 0)
        #if canImport(Darwin)
        var actions: posix_spawn_file_actions_t? = nil
        #else
        var actions = posix_spawn_file_actions_t()
        #endif
        posix_spawn_file_actions_init(&actions)
        posix_spawn_file_actions_adddup2(&actions, input[0], 0)
        posix_spawn_file_actions_adddup2(&actions, output[1], 1)
        for fd in input + output { posix_spawn_file_actions_addclose(&actions, fd) }
        // Built from Foundation on both platforms: Swift on Darwin doesn't expose `environ`.
        let environment = ProcessInfo.processInfo.environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        var pid: pid_t = 0
        precondition(posix_spawn(&pid, binary, &actions, nil, [strdup(binary), strdup("local"), nil], environment) == 0, "spawn \(binary)")
        _ = (close(input[0]), close(output[1]))
        let helper = Helper(input: output[0], output: input[1])
        let closed = await Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams(), route: 5) }.result
        await helper.close()
        var status: Int32 = 0
        XCTAssertEqual(waitpid(pid, &status, 0), pid)
        let after = await Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }.result
        XCTAssertEqual([failure(closed), failure(after)], ["\(LinkError.outcome(.error("route 5 is not open")))", "lost"])
    }

    /// A large call's frame as it goes out (`sent`): the share of it written so far, rising to 1 as the helper reads it,
    /// as 019's HelperConnection.request(sent:) tells an upload's chip (the protocol has no progress of its own).
    func testALargeCallSaysHowMuchOfItIsWritten() async throws {
        signal(SIGPIPE, SIG_IGN)
        var (input, output) = ([Int32](repeating: 0, count: 2), [Int32](repeating: 0, count: 2))
        precondition(pipe(&input) == 0 && pipe(&output) == 0)
        let helper = Helper(input: output[0], output: input[1])
        final class Shares: @unchecked Sendable { let lock = NSLock(); var values: [Double] = [] }
        let shares = Shares()
        let call = Task {
            try await helper.call(Api.Commands.ChatAttachmentPut.self, .init(name: "a.bin", bytes: [UInt8](repeating: 7, count: 1 << 20)),
                                  sent: { share in shares.lock.withLock { shares.values.append(share) } })
        }
        // The helper's end reads it in small pieces, so the link writes it in many.
        let reader = input[0]
        DispatchQueue(label: "slow-helper").async {
            var buffer = [UInt8](repeating: 0, count: 4096)
            while buffer.withUnsafeMutableBytes({ read(reader, $0.baseAddress, $0.count) }) > 0 { usleep(100) }
        }
        let deadline = Date().addingTimeInterval(10)
        while shares.lock.withLock({ shares.values.last }) != 1, Date() < deadline { try await Task.sleep(for: .milliseconds(10)) }
        let values = shares.lock.withLock { shares.values }
        XCTAssertEqual(values.last, 1)
        XCTAssertGreaterThan(values.count, 2, "written in pieces, each said")
        XCTAssertEqual(values, values.sorted())
        XCTAssertLessThan(values.first ?? 1, 1)
        call.cancel()
        await helper.close()
        _ = (close(output[1]), close(output[0]))
    }

    /// The app ended the link (`close`): what it posts after goes nowhere and says so (the app's journal sends that row
    /// to the next helper instead: one written after its input closed was lost), what it posted before went out; a call
    /// after is lost at once.
    func testClosed() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let get = Api.Commands.StatsGet.command(Api.StatsGetParams())
        let before = await helper.post(Api.Commands.StatsGet.self, Api.StatsGetParams())
        await helper.close()
        let after = await helper.post(Api.Commands.StatsGet.self, Api.StatsGetParams())
        let call = await Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }.result
        await peer.read(last: true)
        XCTAssertEqual([before, after], [true, false])
        XCTAssertEqual(failure(call), "lost")
        XCTAssertEqual(peer.written, [.call(Api.EnvelopeCall(route: 0, call: 1, part: get.id.part, command: get.id.id, params: get.encoded()))])
    }

    /// The helper's bytes end: the call in flight ends lost, and later ones.
    func testEnd() async throws {
        var peer = await Peer()
        let helper = peer.helper
        let pending = Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }
        await peer.read()
        await helper.close()
        let lost = await pending.result
        let after = await Task { try await helper.call(Api.Commands.StatsGet.self, Api.StatsGetParams()) }.result
        XCTAssertEqual([failure(lost), failure(after)], ["lost", "lost"])
    }

    /// A remote helper cannot raise the envelope limit (upstream SSHTransportTests testRemoteHelperCannotRaiseTheFrameLimit):
    /// a declared size past `Helper.limit` does not read as soon as the size reads, before its body; one at the limit is
    /// an envelope still cut, waited for (the helper's surface.test.rs a_peer_cannot_raise_the_envelope_limit).
    func testRemoteHelperCannotRaiseTheEnvelopeLimit() {
        let got = { (size: UInt64) -> (Int, Int) in
            let declared = WireWriter.encode { $0.varint(size) }
            let (count, envelopes) = declared.withUnsafeBytes(Helper.envelopes)
            return (count == declared.count ? -1 : count, envelopes.count)
        }
        XCTAssertEqual([Helper.limit, Helper.limit + 1, .max].map(got).map { [$0.0, $0.1] }, [[0, 0], [-1, 1], [-1, 1]])
    }
}
