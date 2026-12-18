import DispatchLink
import DispatchWire
import Foundation

/// Role of a helper link opened through a `HelperTransport`.
public enum HelperTransportRole: Hashable, Sendable {
    case runtime
    case journal
}

/// Process-level helper settings passed across the transport boundary.
public struct HelperTransportSettings: Equatable, Sendable {
    public var lowPower: Bool
    public var outputWindow: Bool
    public var moshServerNetworkTimeout: Int?

    public init(lowPower: Bool = false, outputWindow: Bool = false, moshServerNetworkTimeout: Int? = nil) {
        self.lowPower = lowPower
        self.outputWindow = outputWindow
        self.moshServerNetworkTimeout = moshServerNetworkTimeout
    }
}

/// Live connection returned by a `HelperTransport`.
public struct HelperTransportConnection: Sendable {
    public let helper: Helper
    public let isRunning: @Sendable () -> Bool
    public let ended: Task<Int32?, Never>

    public init(
        helper: Helper,
        isRunning: @escaping @Sendable () -> Bool,
        ended: Task<Int32?, Never>
    ) {
        self.helper = helper
        self.isRunning = isRunning
        self.ended = ended
    }
}

/// Clean I/O boundary for opening a `DispatchLink.Helper` connection.
/// Subprocess launching (macOS), linked C-ABI entry (iOS), scripted test pipes, and recording/replaying
/// transport decorators all sit behind this protocol instead of branching inside domain code.
public protocol HelperTransport: Sendable {
    func open(
        role: HelperTransportRole,
        epoch: UInt64,
        settings: HelperTransportSettings,
        onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
        serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
    ) async throws -> HelperTransportConnection
}

/// Wire framing helpers matching `DispatchLink.Helper` envelope framing (varint length + `Api.Envelope`).
public enum HelperFrameCodec {
    public static let frameLimit: UInt64 = 12_000_013

    public static func encode(_ envelope: Api.Envelope) -> [UInt8] {
        WireWriter.encode { w in w.sized { envelope.write(&$0) } }
    }

    /// Extracts all complete envelopes from the front of `buffer`, leaving trailing partial bytes intact.
    /// A `nil` element indicates a malformed or oversized frame.
    public static func decode(_ buffer: inout [UInt8]) -> [Api.Envelope?] {
        let (consumed, envelopes) = buffer.withUnsafeBytes { raw -> (Int, [Api.Envelope?]) in
            var at = 0
            var out: [Api.Envelope?] = []
            while at < raw.count {
                let width = raw[at] < 0x80 ? 1 : Int(raw[at] >> 4 & 7) + 2
                guard width <= raw.count - at else { break }
                var cursor = WireCursor(UnsafeRawBufferPointer(rebasing: raw[at...]))
                guard let size = cursor.varint(), size <= frameLimit else {
                    return (raw.count, out + [nil])
                }
                guard size <= UInt64(raw.count - at - width) else { break }
                let end = at + width + Int(size)
                guard let envelope = Api.Envelope.decode(UnsafeRawBufferPointer(rebasing: raw[(at + width)..<end])) else {
                    return (raw.count, out + [nil])
                }
                out.append(envelope)
                at = end
            }
            return (at, out)
        }
        if consumed > 0 {
            buffer.removeFirst(consumed)
        }
        return envelopes
    }
}

/// Isolated, instance-scoped wire frame recording log for transport-boundary record/replay.
public final class HelperCaptureLog: @unchecked Sendable {
    public enum Direction: String, Codable, Sendable {
        case outbound // app -> helper
        case inbound  // helper -> app
    }

    public struct Frame: Codable, Equatable, Sendable {
        public let direction: Direction
        public let route: UInt64
        public let part: UInt16
        public let message: UInt16
        public let call: UInt64?
        public let payload: Data

        public init(direction: Direction, route: UInt64, part: UInt16, message: UInt16, call: UInt64?, payload: Data) {
            self.direction = direction
            self.route = route
            self.part = part
            self.message = message
            self.call = call
            self.payload = payload
        }
    }

    private let lock = NSLock()
    private var stored: [Frame]

    public init(frames: [Frame] = []) {
        self.stored = frames
    }

    public var frames: [Frame] {
        lock.withLock { stored }
    }

    public func append(_ frame: Frame) {
        lock.withLock { stored.append(frame) }
    }

    public func record(direction: Direction, envelope: Api.Envelope) {
        let bytes = Data(HelperFrameCodec.encode(envelope))
        switch envelope {
        case .call(let c):
            append(Frame(direction: direction, route: c.route, part: c.part, message: c.command, call: c.call, payload: bytes))
        case .result(let r):
            append(Frame(direction: direction, route: r.route, part: 0, message: 0, call: r.call, payload: bytes))
        case .notify(let n):
            append(Frame(direction: direction, route: n.route, part: n.part, message: n.notify, call: nil, payload: bytes))
        case .cancel(let c):
            append(Frame(direction: direction, route: c.route, part: 0, message: 0, call: c.call, payload: bytes))
        case .unknown:
            append(Frame(direction: direction, route: 0, part: 0, message: 0, call: nil, payload: bytes))
        }
    }

    public func encoded() throws -> Data {
        try JSONEncoder().encode(frames)
    }

    public static func decoded(from data: Data) throws -> HelperCaptureLog {
        HelperCaptureLog(frames: try JSONDecoder().decode([Frame].self, from: data))
    }
}

/// In-memory `HelperTransport` for fast, parallel, zero-subprocess tests using the real `DispatchLink.Helper`.
public final class InMemoryHelperTransport: HelperTransport, @unchecked Sendable {
    public typealias CallHandler = @Sendable (Api.EnvelopeCall) async -> Api.Outcome

    private let handler: CallHandler
    private let lock = NSLock()
    private var inboundContinuations: [UUID: AsyncStream<[UInt8]>.Continuation] = [:]

    public init(handler: @escaping CallHandler) {
        self.handler = handler
    }

    /// Pushes an unsolicited protocol notification to every currently open in-memory connection.
    public func push(_ notify: Api.Notify, route: UInt64 = 0) {
        let envelope = Api.Envelope.notify(
            Api.EnvelopeNotify(route: route, part: notify.id.part, notify: notify.id.id, data: notify.encoded())
        )
        let bytes = HelperFrameCodec.encode(envelope)
        let targets = lock.withLock { Array(inboundContinuations.values) }
        for target in targets {
            target.yield(bytes)
        }
    }

    public func open(
        role: HelperTransportRole,
        epoch: UInt64,
        settings: HelperTransportSettings,
        onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
        serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
    ) async throws -> HelperTransportConnection {
        let connectionID = UUID()
        let (chunks, inbound) = AsyncStream<[UInt8]>.makeStream()
        let (closedStream, finishClosed) = AsyncStream<Int32?>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let outBufferLock = NSLock()
        let state = OutboundBox()

        lock.withLock { inboundContinuations[connectionID] = inbound }

        let callHandler = handler
        let helper = Helper(
            chunks: chunks,
            send: { bytes in
                let envelopes = outBufferLock.withLock { () -> [Api.Envelope?] in
                    state.buffer += bytes
                    return HelperFrameCodec.decode(&state.buffer)
                }
                for case let envelope? in envelopes {
                    if case .call(let call) = envelope {
                        Task {
                            let outcome = await callHandler(call)
                            let reply = Api.Envelope.result(
                                Api.EnvelopeResult(route: call.route, call: call.call, outcome: outcome)
                            )
                            inbound.yield(HelperFrameCodec.encode(reply))
                        }
                    }
                }
            },
            stop: { [weak self] in
                self?.lock.withLock { _ = self?.inboundContinuations.removeValue(forKey: connectionID) }
                inbound.finish()
                finishClosed.yield(0)
                finishClosed.finish()
            }
        )

        if role != .journal {
            await helper.onNotify(onNotify)
        }
        await helper.serve(serve)

        let ended = Task<Int32?, Never> {
            var exitCode: Int32? = 0
            for await code in closedStream { exitCode = code }
            return exitCode
        }
        return HelperTransportConnection(helper: helper, isRunning: { helper.source.running }, ended: ended)
    }

    private final class OutboundBox: @unchecked Sendable {
        var buffer: [UInt8] = []
    }
}

/// Transport-boundary recording decorator: wraps an in-process call handler and records every outbound
/// call and inbound reply/notification into an isolated `HelperCaptureLog` without touching domain state.
public final class RecordingHelperTransport: HelperTransport, @unchecked Sendable {
    private let handler: InMemoryHelperTransport.CallHandler
    public let log: HelperCaptureLog
    private let lock = NSLock()
    private var inboundContinuations: [UUID: AsyncStream<[UInt8]>.Continuation] = [:]

    public init(log: HelperCaptureLog = HelperCaptureLog(), handler: @escaping InMemoryHelperTransport.CallHandler) {
        self.log = log
        self.handler = handler
    }

    public func push(_ notify: Api.Notify, route: UInt64 = 0) {
        let envelope = Api.Envelope.notify(
            Api.EnvelopeNotify(route: route, part: notify.id.part, notify: notify.id.id, data: notify.encoded())
        )
        log.record(direction: .inbound, envelope: envelope)
        let bytes = HelperFrameCodec.encode(envelope)
        let targets = lock.withLock { Array(inboundContinuations.values) }
        for target in targets { target.yield(bytes) }
    }

    public func open(
        role: HelperTransportRole,
        epoch: UInt64,
        settings: HelperTransportSettings,
        onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
        serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
    ) async throws -> HelperTransportConnection {
        let connectionID = UUID()
        let (chunks, inbound) = AsyncStream<[UInt8]>.makeStream()
        let (closedStream, finishClosed) = AsyncStream<Int32?>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let outBufferLock = NSLock()
        let state = OutboundBox()

        lock.withLock { inboundContinuations[connectionID] = inbound }

        let callHandler = handler
        let captureLog = log
        let helper = Helper(
            chunks: chunks,
            send: { bytes in
                let envelopes = outBufferLock.withLock { () -> [Api.Envelope?] in
                    state.buffer += bytes
                    return HelperFrameCodec.decode(&state.buffer)
                }
                for case let envelope? in envelopes {
                    captureLog.record(direction: .outbound, envelope: envelope)
                    if case .call(let call) = envelope {
                        Task {
                            let outcome = await callHandler(call)
                            let reply = Api.Envelope.result(
                                Api.EnvelopeResult(route: call.route, call: call.call, outcome: outcome)
                            )
                            captureLog.record(direction: .inbound, envelope: reply)
                            inbound.yield(HelperFrameCodec.encode(reply))
                        }
                    }
                }
            },
            stop: { [weak self] in
                self?.lock.withLock { _ = self?.inboundContinuations.removeValue(forKey: connectionID) }
                inbound.finish()
                finishClosed.yield(0)
                finishClosed.finish()
            }
        )

        if role != .journal {
            await helper.onNotify(onNotify)
        }
        await helper.serve(serve)

        let ended = Task<Int32?, Never> {
            var exitCode: Int32? = 0
            for await code in closedStream { exitCode = code }
            return exitCode
        }
        return HelperTransportConnection(helper: helper, isRunning: { helper.source.running }, ended: ended)
    }

    private final class OutboundBox: @unchecked Sendable {
        var buffer: [UInt8] = []
    }
}

/// Transport-boundary replaying implementation: answers outbound calls and replays recorded notifications
/// from a `HelperCaptureLog` with zero live helper process and zero global mutable state.
public final class ReplayingHelperTransport: HelperTransport, @unchecked Sendable {
    private struct CallKey: Hashable {
        let route: UInt64
        let part: UInt16
        let command: UInt16
    }

    private let lock = NSLock()
    private var repliesByKey: [CallKey: [Api.Outcome]]
    private var notifications: [Data]

    public init(log: HelperCaptureLog) {
        var callsByNumber: [UInt64: CallKey] = [:]
        var replies: [CallKey: [Api.Outcome]] = [:]
        var notifies: [Data] = []

        for frame in log.frames {
            var bytes = Array(frame.payload)
            let decoded = HelperFrameCodec.decode(&bytes)
            for case let envelope? in decoded {
                switch (frame.direction, envelope) {
                case (.outbound, .call(let call)):
                    callsByNumber[call.call] = CallKey(route: call.route, part: call.part, command: call.command)
                case (.inbound, .result(let result)):
                    if let key = callsByNumber[result.call] {
                        replies[key, default: []].append(result.outcome)
                    }
                case (.inbound, .notify):
                    notifies.append(frame.payload)
                default:
                    break
                }
            }
        }
        self.repliesByKey = replies
        self.notifications = notifies
    }

    public func open(
        role: HelperTransportRole,
        epoch: UInt64,
        settings: HelperTransportSettings,
        onNotify: @escaping @Sendable (Api.Notify, UInt64) -> Void,
        serve: @escaping @Sendable (Api.Command, UInt64) async -> Api.Outcome
    ) async throws -> HelperTransportConnection {
        let (chunks, inbound) = AsyncStream<[UInt8]>.makeStream()
        let (closedStream, finishClosed) = AsyncStream<Int32?>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let outBufferLock = NSLock()
        let state = OutboundBox()

        let helper = Helper(
            chunks: chunks,
            send: { [weak self] bytes in
                guard let self else { return }
                let envelopes = outBufferLock.withLock { () -> [Api.Envelope?] in
                    state.buffer += bytes
                    return HelperFrameCodec.decode(&state.buffer)
                }
                for case let envelope? in envelopes {
                    if case .call(let call) = envelope {
                        let key = CallKey(route: call.route, part: call.part, command: call.command)
                        let outcome: Api.Outcome = self.lock.withLock {
                            guard var queue = self.repliesByKey[key], !queue.isEmpty else {
                                return .error("replay: no recorded outcome for route=\(call.route) part=\(call.part) command=\(call.command)")
                            }
                            let next = queue.removeFirst()
                            self.repliesByKey[key] = queue
                            return next
                        }
                        let reply = Api.Envelope.result(
                            Api.EnvelopeResult(route: call.route, call: call.call, outcome: outcome)
                        )
                        inbound.yield(HelperFrameCodec.encode(reply))
                    }
                }
            },
            stop: {
                inbound.finish()
                finishClosed.yield(0)
                finishClosed.finish()
            }
        )

        if role != .journal {
            await helper.onNotify(onNotify)
        }
        await helper.serve(serve)

        // Deliver recorded notifications once handlers are attached.
        let pendingNotifies = lock.withLock { () -> [Data] in
            defer { notifications = [] }
            return notifications
        }
        for payload in pendingNotifies {
            inbound.yield(Array(payload))
        }

        let ended = Task<Int32?, Never> {
            var exitCode: Int32? = 0
            for await code in closedStream { exitCode = code }
            return exitCode
        }
        return HelperTransportConnection(helper: helper, isRunning: { helper.source.running }, ended: ended)
    }

    private final class OutboundBox: @unchecked Sendable {
        var buffer: [UInt8] = []
    }
}
