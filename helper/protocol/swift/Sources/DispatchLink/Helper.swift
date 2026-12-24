// The app's surface to a helper (spec "How protocol works?"): `call` a command (async, cancelled with its task),
// `onNotify`, and `serve` the helper's own calls, as envelopes (`Api.Envelope`, each after its size, back to back). The
// same bytes go over a helper process's standard input and output (`Helper(input:output:)`, the process running
// `dispatch-helper local`, locally or over ssh) or, built with DISPATCH_LINKED_HELPER, to the helper linked into this
// app (`Helper.linked()`, its C entry: CDispatchHelper). Nothing is held here: state machines live in the helper, a
// notification carries what is newest.

import Dispatch
import Foundation
import DispatchWire

#if canImport(Glibc)
import Glibc
#elseif canImport(Darwin)
import Darwin
#endif

/// The global close (inside Helper, `close` is its own).
private func shut(_ fd: Int32) { _ = close(fd) }

public enum LinkError: Error, Sendable, Equatable {
    /// How the call ended other than ok: its error, unsupported (a command the helper does not know), or an outcome
    /// this version does not know.
    case outcome(Api.Outcome)
    /// Bytes that do not read: the helper's (the link ends with them), or a result that is not its command's.
    case malformed
    /// The link ended with the call in flight, or before it.
    case lost
    /// The helper reported that this host route ended. A sent call may have executed; never resend it automatically.
    case routeEnded
}

/// What the user reads where a call's failure shows as it is, instead of a case's number.
extension LinkError: LocalizedError {
    public var errorDescription: String? {
        switch self {
        case .outcome(.error(let message)): message
        case .outcome: "The helper could not do this."
        case .malformed: "The helper’s answer could not be read."
        case .lost: "The helper’s connection ended before it answered."
        case .routeEnded: "The connection to the host ended."
        }
    }
}

/// A serial executor on a queue of its own, and the executor its tasks prefer (`task`): what runs on it never waits for a
/// thread of Swift's cooperative pool, whose threads the app's synchronous waits may all hold (a replay's query blocks
/// its caller until the link answers).
public final class Serial: SerialExecutor {
    private let queue: DispatchQueue
    nonisolated(unsafe) private static let key = DispatchSpecificKey<Bool>()
    public init(_ label: String) {
        queue = DispatchQueue(label: label)
        queue.setSpecific(key: Self.key, value: true)
    }
    /// Whether this runs on a Serial's queue (the link's, the journal's): a wait here holds what it waits on.
    public static var here: Bool { DispatchQueue.getSpecific(key: key) ?? false }
    public func enqueue(_ job: consuming ExecutorJob) {
        let job = UnownedJob(job)
        queue.async {
            if #available(macOS 15, iOS 18, *) {
                job.runSynchronously(isolatedTo: self.asUnownedSerialExecutor(), taskExecutor: self.asUnownedTaskExecutor())
            } else {
                job.runSynchronously(on: self.asUnownedSerialExecutor())
            }
        }
    }
    public func asUnownedSerialExecutor() -> UnownedSerialExecutor { UnownedSerialExecutor(ordinary: self) }
    /// `body` in a task whose nonisolated work runs here too: an actor's own executor does not keep its tasks off the
    /// pool (a task starts there, and goes there for an AsyncStream's next element or a nonisolated call). Before macOS 15
    /// and iOS 18 (no task executors) a task as any other: the app's replays run where its tests run, on newer systems.
    @discardableResult
    public func task<Success: Sendable>(_ body: @escaping @Sendable () async -> Success) -> Task<Success, Never> {
        if #available(macOS 15, iOS 18, *) { return Task(executorPreference: self, operation: body) }
        return Task(operation: body)
    }
}

@available(macOS 15, iOS 18, *)
extension Serial: TaskExecutor {}

public actor Helper {
    /// Provenance of an input actually consumed by this client, shared by process and linked transports.
    public struct Receipt: Sendable {
        public let source: Source
        public let received: UInt64
        @TaskLocal public static var current: Receipt?
    }

    public final class Source: @unchecked Sendable {
        private let lock = NSLock()
        private var received: UInt64 = 0
        private var admitted: UInt64 = 0
        private var consumed: UInt64 = 0
        private var next: UInt64 = 0
        private var ended: LinkError?
        private var waiting: [UInt64: (UInt64, CheckedContinuation<Void, Error>)] = [:]
        private var metadata: [Key: @Sendable (Api.EnvelopeResult) -> Void] = [:]
        private struct Key: Hashable { let route: UInt64, call: UInt64 }

        /// The exact metadata call is registered before its bytes are sent. Other results remain ordinary input.
        public func exclude(route: UInt64, call: UInt64, received: @escaping @Sendable (Api.EnvelopeResult) -> Void = { _ in }) {
            lock.withLock {
                let key = Key(route: route, call: call)
                precondition(metadata[key] == nil)
                metadata[key] = received
            }
        }

        fileprivate func take(_ envelope: Api.Envelope) -> Receipt? {
            if case .result(let value) = envelope,
               let completed = lock.withLock({ metadata.removeValue(forKey: Key(route: value.route, call: value.call)) }) {
                completed(value)
                return nil
            }
            return lock.withLock {
                precondition(received < .max)
                received += 1
                return Receipt(source: self, received: received)
            }
        }

        public var position: UInt64 { lock.withLock { received } }
        public var frontier: (received: UInt64, admitted: UInt64) { lock.withLock { (received, admitted) } }
        public var drained: Bool { lock.withLock { metadata.isEmpty } }
        public var running: Bool { lock.withLock { ended == nil } }

        /// A callback completed on the real input executor, including the queue admission it performs.
        fileprivate func finish(_ receipt: Receipt?) {
            guard let receipt else { return }
            let ready = lock.withLock { () -> [CheckedContinuation<Void, Error>] in
                precondition(receipt.received == consumed + 1)
                consumed = receipt.received
                let ids = waiting.keys.filter { waiting[$0]!.0 <= consumed }
                return ids.map { waiting.removeValue(forKey: $0)!.1 }
            }
            ready.forEach { $0.resume() }
        }

        public func wait(until position: UInt64) async throws {
            let id = lock.withLock { () -> UInt64 in precondition(next < .max); next += 1; return next }
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (wake: CheckedContinuation<Void, Error>) in
                    lock.withLock {
                        if Task.isCancelled { wake.resume(throwing: CancellationError()) }
                        else if consumed >= position { wake.resume() }
                        else if let ended { wake.resume(throwing: ended) }
                        else { waiting[id] = (position, wake) }
                    }
                }
            } onCancel: {
                let wake = self.lock.withLock { self.waiting.removeValue(forKey: id)?.1 }
                wake?.resume(throwing: CancellationError())
            }
        }

        fileprivate func end(_ why: LinkError) {
            let ready = lock.withLock { () -> [CheckedContinuation<Void, Error>] in
                ended = why
                defer { waiting = [:]; metadata = [:] }
                return waiting.values.map { $0.1 }
            }
            ready.forEach { $0.resume(throwing: why) }
        }

        fileprivate func sent(_ envelope: Api.Envelope) {
            guard case .call(let value) = envelope else { return }
            lock.withLock {
                if metadata[Key(route: value.route, call: value.call)] == nil { admitted = value.call }
            }
        }
    }
    public nonisolated let source = Source()

    /// Its own queue: the link answers whoever waits on it, also when every thread of Swift's cooperative pool is held by
    /// a synchronous wait on it.
    private nonisolated let serial = Serial("dispatch-link")
    public nonisolated var unownedExecutor: UnownedSerialExecutor { serial.asUnownedSerialExecutor() }

    struct Call: Hashable {
        var route: UInt64
        var number: UInt64
    }

    /// The most a watched frame's write takes at a time (a pipe's buffer).
    static let piece = 65_536
    let send: @Sendable ([UInt8]) -> Void
    /// `send` telling `written` how many of the bytes are out so far, as they go (a process link's; nil: `send`, all
    /// told at once): what a large call's `sent` follows.
    let watched: (@Sendable ([UInt8], @escaping @Sendable (Int) -> Void) -> Void)?
    let stop: @Sendable () -> Void
    /// Bytes of an envelope not complete yet.
    var buffer: [UInt8] = []
    /// The helper's bytes this link took in, as it last said it (spec "helper interfaces", the link's heartbeat; nil: it says
    /// nothing), and whether it handled anything but the helper's heartbeats since: only then it says so again. A count
    /// of heartbeat bytes was wrong when a heartbeat came split across chunks: its first bytes were said before it
    /// decoded, and what came after it went unsaid (a hang seen live).
    var taken: UInt64?
    var said: UInt64 = 0
    var fresh = false
    /// Why the link ended: calls in flight ended with it, later ones end lost.
    var ended: LinkError?
    /// The app ended it (`close`): nothing more goes out (written after the helper's input closed, it would be lost).
    var closed = false
    /// Host routes reported ended on this link. A new helper has its own route space.
    var endedRoutes = Set<UInt64>()
    /// The last call number: one sequence over all routes, so unique on each, from 1.
    var number: UInt64 = 0
    var calls: [Call: @Sendable (Result<[UInt8], Error>) -> Void] = [:]
    /// Close results can arrive after their caller canceled; the route still ended if the helper closed it.
    var closing: [Call: UInt64] = [:]
    var notified: [@Sendable (Api.Notify, UInt64) -> Void] = []
    /// What answers the helper's calls (none: each unsupported), and the calls being answered, by the helper's number.
    var answer: (@Sendable (Api.Command, UInt64) async -> Api.Outcome)?
    var served: [Call: Task<Void, Never>] = [:]

    /// `chunks`: the helper's bytes as they come (ending when it does); `send`: the app's bytes to it; `stop`: ends it.
    /// `heartbeat`: it says what it took (ssh.received, the helper's paced link: an object's next state comes once the
    /// last was taken, spec "State machines"), first 0, its opt-in; then after each chunk it took.
    public init(chunks: AsyncStream<[UInt8]>, send: @escaping @Sendable ([UInt8]) -> Void, stop: @escaping @Sendable () -> Void, heartbeat: Bool = false,
                watched: (@Sendable ([UInt8], @escaping @Sendable (Int) -> Void) -> Void)? = nil) {
        (self.send, self.watched, self.stop, self.taken) = (send, watched, stop, heartbeat ? 0 : nil)
        if heartbeat { send(Self.encoded(Self.heartbeat(0))) }
        serial.task { await self.feed(chunks) }
    }

    /// The helper's bytes as they come, on this actor's queue, then the link's end.
    func feed(_ chunks: AsyncStream<[UInt8]>) async {
        for await chunk in chunks { receive(chunk); took(UInt64(chunk.count)) }
        end(.lost)
    }

    /// Over a helper process's standard output (`input`, read here) and standard input (`output`, written here). A
    /// write to a helper that ended fails instead of signalling on Apple's systems (F_SETNOSIGPIPE); elsewhere the app
    /// ignores SIGPIPE.
    public init(input: Int32, output: Int32) { self.init(input: input, output: output, observe: { _, _, _ in }) }

    #if DEBUG
    /// Capture's actual transport observer; protocol attempts and OS write outcomes are separate facts.
    public static func observed(input: Int32, output: Int32, observe: @escaping @Sendable (UInt32, Int64, [UInt8]) -> Void) -> Helper {
        Helper(input: input, output: output, observe: observe)
    }
    #endif

    private init(input: Int32, output: Int32, observe: @escaping @Sendable (UInt32, Int64, [UInt8]) -> Void) {
        #if canImport(Darwin)
        _ = fcntl(output, F_SETNOSIGPIPE, 1)
        #endif
        let (chunks, more) = AsyncStream<[UInt8]>.makeStream()
        DispatchQueue(label: "helper-input").async {
            var buffer = [UInt8](repeating: 0, count: 1 << 16)
            for _ in 0... {
                let n = buffer.withUnsafeMutableBytes { read(input, $0.baseAddress, $0.count) }
                if n < 0 && errno == EINTR { continue }
                guard n > 0 else { observe(n == 0 ? 4 : 10, n == 0 ? 0 : Int64(errno), []); break }
                let bytes = Array(buffer[..<n])
                observe(2, 0, bytes)
                more.yield(bytes)
            }
            more.finish()
        }
        // The app's bytes go out in order on a queue of their own, never holding the link: a helper that stopped reading
        // until its answers are taken must not keep the link from taking them (and saying so).
        let out = DispatchQueue(label: "helper-output")
        let put: @Sendable ([UInt8], (@Sendable (Int) -> Void)?) -> Void = { bytes, written in out.async {
            observe(8, 0, bytes)
            var at = 0
            for _ in 0... {
                guard at < bytes.count else { return }
                // A blocking write takes all it is given at once: a watched frame goes in pieces, each told.
                let end = written == nil ? bytes.count : min(bytes.count, at + Self.piece)
                let n = bytes[at..<end].withUnsafeBytes { write(output, $0.baseAddress, $0.count) }
                if n < 0 && errno == EINTR { continue }
                // The helper ended: its output's end comes, and with it the calls' end.
                guard n > 0 else { observe(9, Int64(errno), []); return }
                observe(3, Int64(n), [])
                at += n
                written?(at)
            }
        } }
        self.init(chunks: chunks, send: { put($0, nil) }, stop: { out.async { shut(output) } }, heartbeat: true,
                  watched: { put($0, $1) })
    }

    /// `handler` gets each notification, with the route it came on (0: the helper itself). One this version does not
    /// know is skipped.
    public func onNotify(_ handler: @escaping @Sendable (Api.Notify, UInt64) -> Void) {
        notified.append(handler)
    }

    /// `handler` answers the helper's calls, each with the route it came on, in a task of its own: what it returns goes
    /// back as that call's outcome. The helper's cancel of a call cancels its task, and nothing answers it. Without a
    /// handler, or for a command this version does not know, the answer is unsupported (spec Phase 2).
    public func serve(_ handler: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome) {
        answer = handler
    }

    /// Calls `command` (an `Api.Commands` descriptor) with `params` on `route`: 0 is the helper itself, a host it
    /// opened (`ssh.open`) the route that gave back. Failures include `LinkError.outcome` and `routeEnded` for an ended
    /// host. Cancellation tells the helper unless the route already ended, and ignores the later result.
    /// `numbered` gets the call's number before it goes out: the helper's calls made for it name that number. `sent`
    /// gets the share of its frame written so far, 0 to 1, on the writing queue (an upload's progress, as 019's
    /// HelperConnection.request(sent:)): written, not yet received.
    public nonisolated func call<C: Api.Call>(
        _ command: C.Type, _ params: C.Params, route: UInt64 = 0, numbered: @escaping @Sendable (UInt64) -> Void = { _ in },
        sent: (@Sendable (Double) -> Void)? = nil
    ) async throws -> C.Result {
        let data = try await call(C.command(params), route: route, numbered: numbered, sent: sent)
        guard let result = data.withUnsafeBytes({ C.readResult($0) }) else { throw LinkError.malformed }
        return result
    }

    /// `command` called on `route`: its result's bytes (typed `call` reads them, off this actor: the generated
    /// params and results need not be Sendable).
    func call(_ command: Api.Command, route: UInt64, numbered: @Sendable (UInt64) -> Void,
              sent: (@Sendable (Double) -> Void)? = nil) async throws -> [UInt8] {
        guard ended == nil, !closed else { throw LinkError.lost }
        guard !endedRoutes.contains(route) else { throw LinkError.routeEnded }
        number += 1
        let call = Call(route: route, number: number)
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { c in
                // Cancelled before the call went out: nothing to tell the helper.
                guard !Task.isCancelled else { return c.resume(throwing: CancellationError()) }
                numbered(call.number)
                calls[call] = { c.resume(with: $0) }
                if route == 0, case .ssh(.close(let host)) = command { closing[call] = host.route }
                let (part, id) = command.id
                put(.call(Api.EnvelopeCall(route: route, call: call.number, part: part, command: id, params: command.encoded())), sent: sent)
            }
        } onCancel: {
            self.serial.task { await self.cancel(call) }
        }
    }

    /// `command` called on `route` without waiting for its result, ignored when it comes: posts and calls go out in the
    /// order they are made, numbered as calls are (the app's journal rows to its helper: a round trip each would cost
    /// what the rows are many). Whether it went out: once the link ended or the app closed it, nothing goes.
    @discardableResult
    public nonisolated func post<C: Api.Call>(
        _ command: C.Type, _ params: C.Params, route: UInt64 = 0,
        numbered: @escaping @Sendable (UInt64) -> Void = { _ in },
        completed: (@Sendable (Result<Void, Error>) -> Void)? = nil
    ) async -> Bool {
        let received: (@Sendable (Result<[UInt8], Error>) -> Void)?
        if let completed {
            received = { result in completed(result.flatMap { bytes in
                guard bytes.withUnsafeBytes({ C.readResult($0) }) != nil else { return .failure(LinkError.malformed) }
                return .success(())
            }) }
        } else { received = nil }
        return await post(C.command(params), route: route, numbered: numbered, completed: received)
    }

    func post(_ command: Api.Command, route: UInt64, numbered: @Sendable (UInt64) -> Void,
              completed: (@Sendable (Result<[UInt8], Error>) -> Void)?) -> Bool {
        guard ended == nil, !closed else { return false }
        guard !endedRoutes.contains(route) else { return false }
        number += 1
        numbered(number)
        if let completed { calls[Call(route: route, number: number)] = completed }
        if route == 0, case .ssh(.close(let host)) = command { closing[Call(route: route, number: number)] = host.route }
        let (part, id) = command.id
        put(.call(Api.EnvelopeCall(route: route, call: number, part: part, command: id, params: command.encoded())))
        return true
    }

    static func heartbeat(_ bytes: UInt64) -> Api.Envelope {
        let notify = Api.Notify.ssh(.received(Api.SshReceived(bytes: bytes)))
        return .notify(Api.EnvelopeNotify(route: 0, part: notify.id.part, notify: notify.id.id, data: notify.encoded()))
    }

    static let beat = Api.Notify.ssh(.received(Api.SshReceived())).id

    static func encoded(_ envelope: Api.Envelope) -> [UInt8] { WireWriter.encode { w in w.sized { envelope.write(&$0) } } }

    /// It took `count` more of the helper's bytes: it says so, unless all it handled since were the helper's heartbeats.
    func took(_ count: UInt64) {
        guard let taken = taken.map({ $0 + count }), ended == nil, !closed else { return }
        self.taken = taken
        guard fresh else { return }
        (said, fresh) = (taken, false)
        send(Self.encoded(Self.heartbeat(taken)))
    }

    /// Ends the link (the helper's input ends); its calls in flight end lost when its output does.
    public func close() {
        closed = true
        stop()
    }

    func cancel(_ call: Call) {
        guard let c = calls.removeValue(forKey: call) else { return }
        if !endedRoutes.contains(call.route) { put(.cancel(Api.EnvelopeCancel(route: call.route, call: call.number))) }
        c(.failure(CancellationError()))
    }

    func put(_ envelope: Api.Envelope, sent: (@Sendable (Double) -> Void)? = nil) {
        source.sent(envelope)
        let bytes = WireWriter.encode { w in w.sized { envelope.write(&$0) } }
        guard let sent else { return send(bytes) }
        guard let watched else { send(bytes); return sent(1) }
        let total = Double(bytes.count)
        watched(bytes) { sent(Double($0) / total) }
    }

    func end(_ why: LinkError) {
        guard ended == nil else { return }
        ended = why
        source.end(why)
        for c in calls.values { c(.failure(why)) }
        calls = [:]
        closing = [:]
        for task in served.values { task.cancel() }
        served = [:]
    }

    /// A served call's outcome, unless the helper cancelled it or the link ended.
    func answered(_ call: Call, _ outcome: Api.Outcome) {
        guard served.removeValue(forKey: call) != nil else { return }
        put(.result(Api.EnvelopeResult(route: call.route, call: call.number, outcome: outcome)))
    }

    /// The helper's bytes: a chunk may end inside an envelope (kept until the rest comes).
    func receive(_ bytes: [UInt8]) {
        guard ended == nil else { return }
        buffer += bytes
        let (count, envelopes) = buffer.withUnsafeBytes(Helper.envelopes)
        buffer.removeFirst(count)
        envelopes.forEach(take)
    }

    /// The largest envelope the app reads; a helper never raises it (the helper's surface.rs `LIMIT`, upstream's frame
    /// limit: 2dc162c9 Dispatch/Helper/HelperWire.swift `limit`).
    static let limit: UInt64 = 12_000_013

    /// The whole envelopes at the start of `raw`: how many bytes they take, and each; a last nil: from there nothing
    /// reads (a size past `limit` too, as soon as it reads: its body is never buffered).
    static func envelopes(_ raw: UnsafeRawBufferPointer) -> (Int, [Api.Envelope?]) {
        var (at, out) = (0, [Api.Envelope?]())
        for _ in 0... {
            guard at < raw.count else { break }
            // The size's own length, from its first byte (WireCursor.varint).
            let width = raw[at] < 0x80 ? 1 : Int(raw[at] >> 4 & 7) + 2
            guard width <= raw.count - at else { break }
            var c = WireCursor(UnsafeRawBufferPointer(rebasing: raw[at...]))
            guard let size = c.varint(), size <= limit else { return (raw.count, out + [nil]) }
            guard size <= UInt64(raw.count - at - width) else { break }
            let end = at + width + Int(size)
            guard let envelope = Api.Envelope.decode(UnsafeRawBufferPointer(rebasing: raw[at + width..<end])) else { return (raw.count, out + [nil]) }
            out.append(envelope)
            at = end
        }
        return (at, out)
    }

    func take(_ envelope: Api.Envelope?) {
        guard ended == nil else { return }
        guard let envelope else { return end(.malformed) }
        // The helper's heartbeat is the link's, never a notification.
        if case .notify(let n) = envelope, n.route == 0, n.part == Self.beat.part, n.notify == Self.beat.id {
            return
        }
        fresh = true
        let receipt = source.take(envelope)
        Receipt.$current.withValue(receipt) { consumed(envelope) }
        source.finish(receipt)
    }

    private func consumed(_ envelope: Api.Envelope) {
        switch envelope {
        case .result(let r):
            let call = Call(route: r.route, number: r.call)
            // A canceled close still takes effect if its result says the helper closed the route.
            let target = closing.removeValue(forKey: call)
            if let target, case .ok = r.outcome {
                precondition(target > 0, "SSH route allocator cannot issue route zero")
                retire(target)
            }
            guard let c = calls.removeValue(forKey: call) else { return }
            guard case .ok(let data) = r.outcome else { return c(.failure(LinkError.outcome(r.outcome))) }
            c(.success(data))
        case .notify(let n):
            guard Api.Notify.knows(n.part, n.notify) else { return }
            guard let notify = n.data.withUnsafeBytes({ Api.Notify.read(n.part, n.notify, $0) }) else {
                // The helper itself (route 0) said what this app cannot read: the link is broken. A host's (another
                // route, relayed by the helper as it came) ends that host only, never this helper and its shells.
                guard n.route != 0 else { return end(.malformed) }
                return endRoute(n.route)
            }
            if n.route == 0, case .ssh(.ended(let host)) = notify {
                retire(host.route)
            }
            notified.forEach { $0(notify, n.route) }
        case .call(let c):
            let call = Call(route: c.route, number: c.call)
            // The helper numbers its calls once: the same one twice in flight is a broken helper.
            guard served[call] == nil else { return end(.malformed) }
            guard let answer, let command = c.params.withUnsafeBytes({ Api.Command.read(c.part, c.command, $0) }) else {
                return put(.result(Api.EnvelopeResult(route: c.route, call: c.call, outcome: .unsupported)))
            }
            // The task runs on this actor: the handler's outcome is put in order with everything else.
            served[call] = Task {
                let outcome = await answer(command, c.route)
                self.answered(call, outcome)
            }
        case .cancel(let c): served.removeValue(forKey: Call(route: c.route, number: c.call))?.cancel()
        // A variant this version does not know is skipped.
        case .unknown: break
        }
    }

    /// A host route the app gives up on (it sent what this app cannot read): the helper closes it, its calls in flight
    /// end `routeEnded`, and the app hears it ended as from the helper (ssh.ended), since a route the app closes is
    /// not reported back.
    private func endRoute(_ route: UInt64) {
        guard route != 0, route < .max, !endedRoutes.contains(route) else { return }
        _ = post(.ssh(.close(Api.SshRoute(route: route))), route: 0, numbered: { _ in }, completed: nil)
        retire(route)
        let ended = Api.Notify.ssh(.ended(Api.SshEnded(route: route, why: "The host sent a message Dispatch cannot read.")))
        notified.forEach { $0(ended, 0) }
    }

    private func retire(_ route: UInt64) {
        precondition(route < .max, "SSH route allocator cannot issue this route")
        endedRoutes.insert(route)
        guard route != 0 else { return } // Zero names this helper, not an SSH host route.
        for call in calls.keys.filter({ $0.route == route }) {
            closing.removeValue(forKey: call)
            calls.removeValue(forKey: call)?(.failure(LinkError.routeEnded))
        }
    }
}

// The iPhone has no processes: its app always links the helper (spec "Protocol": "required for ios").
#if DISPATCH_LINKED_HELPER || os(iOS)
import CDispatchHelper

/// What the C entry calls back with: the stream the helper's bytes go to.
// The mutable capture buffer is accessed only under lock; the continuation is Sendable.
private final class Chunks: @unchecked Sendable {
    let more: AsyncStream<[UInt8]>.Continuation
    #if DEBUG
    private struct Capture: Sendable {
        let enabled: Bool
        var observer: (@Sendable (UInt32, Int64, [UInt8]) -> Void)?
        var pending: [[UInt8]?] = []
    }
    private let lock = NSLock()
    private var capture: Capture
    #endif
    init(_ more: AsyncStream<[UInt8]>.Continuation, recording: Bool = false) {
        self.more = more
        #if DEBUG
        capture = Capture(enabled: recording)
        #endif
    }
    func receive(_ bytes: [UInt8]?) {
        #if DEBUG
        lock.withLock {
            guard capture.enabled else { return }
            if let observer = capture.observer { observer(bytes == nil ? 4 : 2, 0, bytes ?? []) }
            else { capture.pending.append(bytes) }
        }
        #endif
        if let bytes { more.yield(bytes) } else { more.finish() }
    }
    #if DEBUG
    func observe(_ observer: @escaping @Sendable (UInt32, Int64, [UInt8]) -> Void) {
        lock.withLock {
            precondition(capture.enabled && capture.observer == nil)
            for bytes in capture.pending { observer(bytes == nil ? 4 : 2, 0, bytes ?? []) }
            capture.pending = []; capture.observer = observer
        }
    }
    #endif
}

/// The C entry's handle, ended once.
private final class Entry: @unchecked Sendable {
    let entry: OpaquePointer
    let chunks: Unmanaged<Chunks>
    var closed = false
    let queue = DispatchQueue(label: "helper-linked")
    init(_ entry: OpaquePointer, _ chunks: Unmanaged<Chunks>) { (self.entry, self.chunks) = (entry, chunks) }
}

/// A linked entry's callback: the bytes it writes go to its context's stream, then its end.
private typealias Receive = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int) -> Void

extension Helper {
    #if os(iOS)
    /// Whether the linked helper keeps `client`'s hardware key between its logins (`SshOpenParams.client`): from its run's
    /// start to its end, which frees the key. Heard at once, not in the link's order (helper/ssh keys.rs `Held`).
    public static func hold(client: String, _ held: Bool) { dispatch_helper_ssh_client(client, held) }

    /// Every hardware key the linked helper kept goes: one was removed from the phone. Held clients open theirs again.
    public static func forgetKeys() { dispatch_helper_ssh_client(nil, false) }
    #endif

    /// The helper linked into this app, through its C entry, recording under `capture` (a case's capture pattern; nil:
    /// none); and how it ended once closed (nil: well, else why). Nil when it could not start.
    public static func linked(capture: String? = nil) -> (helper: Helper, ended: Task<String?, Never>)? {
        open({ receive, context in capture.map { dispatch_helper_open(receive, context, $0) } ?? dispatch_helper_open(receive, context, nil) }, heartbeat: true)
    }

    #if DEBUG
    /// Capture-only System owner and its observer. The observer is sealed by the same close as the journal.
    public static func journal(capture: String) -> (helper: Helper, ended: Task<String?, Never>, observe: @Sendable (UInt64, UInt64, UInt32, Int64, [UInt8]) -> Bool, bind: @Sendable (UInt64, UInt64, OpaquePointer) -> Bool)? {
        var handle: Entry?
        guard let opened = open({ receive, context in dispatch_helper_journal_open(receive, context, capture) }, taking: { handle = $0; return true }), let handle else { return nil }
        return (opened.helper, opened.ended, { source, epoch, operation, value, bytes in
            handle.queue.sync {
                guard !handle.closed else { return false }
                return bytes.withUnsafeBufferPointer {
                    dispatch_helper_observe(handle.entry, source, epoch, operation, value, $0.baseAddress, $0.count, nil) == 0
                }
            }
        }, { source, epoch, owner in
            handle.queue.sync {
                guard !handle.closed else { return false }
                return dispatch_helper_observe(handle.entry, source, epoch, 1, 0, nil, 0, owner) == 0
            }
        })
    }

    /// Uses the same capture boundary for a linked business helper. Initial callbacks stay buffered until its bind.
    public static func observedLinked(capture: String?, binding: (OpaquePointer) -> (index: Int, observe: @Sendable (UInt32, Int64, [UInt8]) -> Void)?) -> (helper: Helper, ended: Task<String?, Never>, index: Int?)? {
        var bound: (index: Int, observe: @Sendable (UInt32, Int64, [UInt8]) -> Void)?
        guard let opened = open({ receive, context in
            capture.map { dispatch_helper_open(receive, context, $0) } ?? dispatch_helper_open(receive, context, nil)
        }, buffering: true, heartbeat: true, taking: { handle in
            bound = binding(handle.entry)
            if let bound { handle.chunks.takeUnretainedValue().observe(bound.observe) }
            else { handle.chunks.takeUnretainedValue().observe { _, _, _ in } }
            return true
        }) else { return nil }
        return (opened.helper, opened.ended, bound?.index)
    }
    #endif

    #if DEBUG
    /// A recorded case's `start`-th helper start (from 0) served as this app's helper: the replay crate's peer, as
    /// replay-peer serves the Mac's app (test builds only). How it ended says where the app left the recording.
    public static func replayed(case folder: String, start: Int) -> (helper: Helper, ended: Task<String?, Never>)? {
        open { receive, context in dispatch_replay_open(receive, context, folder, UInt64(start)) }
    }
    #endif

    /// The entry `make` opens, as a Helper: sends and the stop run on the Helper actor; the stop waits for the entry's
    /// last bytes, and `ended` has why it failed, if it did.
    /// `heartbeat`: an app link (it says what it took, `init(chunks:send:stop:heartbeat:)`); the journal's says nothing.
    private static func open(_ make: (Receive, UnsafeMutableRawPointer) -> OpaquePointer?, buffering: Bool = false, heartbeat: Bool = false, taking: (Entry) -> Bool = { _ in true }) -> (helper: Helper, ended: Task<String?, Never>)? {
        let (chunks, more) = AsyncStream<[UInt8]>.makeStream()
        let context = Unmanaged.passRetained(Chunks(more, recording: buffering))
        guard let entry = make({ context, bytes, size in
            let chunks = Unmanaged<Chunks>.fromOpaque(context!).takeUnretainedValue()
            chunks.receive(bytes.flatMap { size > 0 ? Array(UnsafeBufferPointer(start: $0, count: size)) : nil })
        }, context.toOpaque()) else {
            context.release()
            return nil
        }
        let handle = Entry(entry, context)
        guard taking(handle) else {
            _ = dispatch_helper_close(entry, nil, 0)
            context.release()
            return nil
        }
        let (closed, close) = AsyncStream<String?>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let queue = handle.queue
        // In order on the entry's queue, never holding the link (as a process's); the stop after them waits for them.
        let helper = Helper(chunks: chunks, send: { bytes in
            queue.async {
                guard !handle.closed else { return }
                _ = bytes.withUnsafeBufferPointer { dispatch_helper_send(handle.entry, $0.baseAddress, $0.count) }
            }
        }, stop: {
            queue.sync {
                guard !handle.closed else { return }
                handle.closed = true
                var message = [CChar](repeating: 0, count: 1024)
                let failed = dispatch_helper_close(handle.entry, &message, message.count) != 0
                handle.chunks.release()
                close.yield(failed ? String(cString: message) : nil)
                close.finish()
            }
        }, heartbeat: heartbeat)
        return (helper, Task { for await why in closed { return why }; return nil })
    }
}
#endif
