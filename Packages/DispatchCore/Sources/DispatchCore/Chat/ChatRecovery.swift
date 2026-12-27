import Foundation

/// What a failed send means for the message (never send twice, never drop silently).
public enum ChatRefusal: Equatable, Sendable {
    /// Nothing was typed and the reason passes by itself: the message waits in the queue and goes again.
    case passes
    /// Nothing was typed, and only the user can change why.
    case needsUser
    /// It may have been delivered: never sent again without the user or the transcript saying so.
    case uncertain
}

extension ChatDeliveryPolicy {
    /// Refusals that prove nothing was typed and pass by themselves: the agent's prompt is not showing yet, another
    /// input is being typed, a menu covers the prompt, the terminal took nothing, the helper closed before it typed.
    public static let passingCodes: Set<String> = ["not_ready", "busy", "input", "attention", "deadline", "interrupted"]

    /// Of those, the ones that may last: what the agent shows or does ends them, however long that takes.
    public static let lastingCodes: Set<String> = ["not_ready", "busy", "attention"]

    /// `uncertain`: the failure does not prove that nothing was typed.
    public static func refusal(code: String?, uncertain: Bool) -> ChatRefusal {
        if uncertain { return .uncertain }
        return code.map(passingCodes.contains) == true ? .passes : .needsUser
    }
}

/// How long something that failed for now is tried again: soon at first, then less often, and not for ever.
public struct ChatRetry: Equatable, Sendable {
    public let delays: [Double]
    public let limit: Int
    public private(set) var attempts = 0

    /// `limit`: tries in all; past `delays`, the last one repeats.
    public init(delays: [Double], limit: Int) {
        self.delays = delays.isEmpty ? [1] : delays
        self.limit = limit
    }

    /// A refused message: about a minute in all, then it says why it waits for the user.
    public static let message = ChatRetry(delays: [1, 1, 2, 3, 5], limit: 14)
    /// A chat that did not open: about five minutes in all.
    public static let opening = ChatRetry(delays: [1, 2, 5, 10, 20, 30], limit: 14)

    /// Seconds until the next try; nil when it has been tried often enough. `ends`: whether the tries are counted (a
    /// reason only the agent or the user ends, such as an open menu, is waited out however long it takes).
    public mutating func next(ends: Bool = true) -> Double? {
        guard !ends || attempts < limit else { return nil }
        attempts = min(attempts + 1, 1_000_000)
        return delays[min(attempts, delays.count) - 1]
    }

    /// Seconds until a message refused with `code`, for a reason that passes, goes again; nil once it waits for the user.
    /// What the agent shows is waited out (`ChatDeliveryPolicy.lastingCodes`), any other reason only so often.
    public mutating func next(after code: String?) -> Double? {
        next(ends: !ChatDeliveryPolicy.lastingCodes.contains(code ?? ""))
    }

    /// Whether a chat that failed to open with `code` can open by itself later. An agent that ended, a grant that is
    /// missing and a link that went have their own way back.
    public static func reopens(code: String?) -> Bool {
        guard let code else { return false }
        return !["agent_exited", "expired", "permission_denied", "unsupported", "too_large", "setup", "lost",
                 "connection_closed", "closed"].contains(code)
    }
}

/// What a message whose delivery is uncertain is looked for with: the user's rows the transcript had when it was sent.
/// A row counts only when it is new since then, so an earlier message with the same words never settles this one.
public struct ChatDeliveryEvidence: Equatable, Sendable {
    public let known: Set<String>
    /// The newest row's time on the agent's machine: another row must be later, whatever this device's clock says.
    public let newest: Int64?

    public init(rows: [(id: String, time: Int64?)]) {
        var known: Set<String> = [], newest: Int64?
        for row in rows {
            known.insert(row.id)
            if let time = row.time { newest = max(newest ?? time, time) }
        }
        (self.known, self.newest) = (known, newest)
    }

    public func isNew(id: String, time: Int64?) -> Bool {
        guard !known.contains(id) else { return false }
        guard let newest else { return true }
        return time.map { $0 > newest } ?? false
    }

    /// The looser reading, for a prompt known to be on its way: a row without a time, or as old as the newest one, may be it.
    public func mayBeNew(id: String, time: Int64?) -> Bool {
        guard !known.contains(id), let newest, let time else { return !known.contains(id) }
        return time >= newest
    }
}

/// A state a chat should leave by itself.
public enum ChatStall: String, CaseIterable, Sendable {
    /// `chat.open` was sent and nothing came.
    case opening
    /// The agent took a message, and neither its turn nor its row came.
    case acknowledgement
    /// The agent works and nothing was heard of it.
    case working
}

/// Notices a chat that stays in a state it should leave, and says so to `stalled`, again each time it has lasted twice
/// as long, then each 16 times the limit. It acts on nothing itself: what the helper says when asked again decides
/// (docs/architecture.md, Chat).
@MainActor public final class ChatWatchdog {
    public struct Limits: Sendable {
        public var opening: Double, acknowledgement: Double, working: Double
        public init(opening: Double = 15, acknowledgement: Double = 30, working: Double = 90) {
            (self.opening, self.acknowledgement, self.working) = (opening, acknowledgement, working)
        }
        subscript(_ stall: ChatStall) -> Double {
            switch stall { case .opening: opening; case .acknowledgement: acknowledgement; case .working: working }
        }
    }

    private struct Watch {
        var began: ContinuousClock.Instant
        var heard: ContinuousClock.Instant
        /// How often it was said since something was heard, and when last.
        var told = 0
        var last: ContinuousClock.Instant?
    }

    public var limits: Limits
    /// The state, how long it has lasted in seconds, and which time this is, from 1.
    public var stalled: ((ChatStall, Double, Int) -> Void)?
    private var watches: [ChatStall: Watch] = [:]
    private var task: Task<Void, Never>?
    private var wakes: ContinuousClock.Instant?

    public init(limits: Limits = Limits()) { self.limits = limits }

    isolated deinit { task?.cancel() }

    public func isWatching(_ stall: ChatStall) -> Bool { watches[stall] != nil }

    /// Whether the chat is in the state now: starts or ends the watch, and changes nothing while it stays the same.
    public func watch(_ stall: ChatStall, _ present: Bool) {
        guard present != (watches[stall] != nil) else { return }
        let now = ContinuousClock.now
        watches[stall] = present ? Watch(began: now, heard: now) : nil
        arm()
    }

    /// Something was heard of the chat: what is watched is alive. The timer is not moved (a stream says this often);
    /// it looks again when it fires.
    public func heard(_ stall: ChatStall) {
        guard watches[stall] != nil else { return }
        watches[stall]?.heard = .now
        watches[stall]?.told = 0
        watches[stall]?.last = nil
    }

    public func stop() {
        watches = [:]
        arm()
    }

    private func due(_ stall: ChatStall, _ watch: Watch) -> ContinuousClock.Instant {
        // From the last time it was said, not from `heard`: past the longest wait (or a sleep of the machine) a time
        // counted from there is always over, and the timer fired without a pause.
        (watch.last ?? watch.heard).advanced(by: .seconds(limits[stall] * Double(1 << min(max(watch.told - 1, 0), 4))))
    }

    private func arm() {
        guard let next = watches.map({ due($0.key, $0.value) }).min() else {
            task?.cancel()
            (task, wakes) = (nil, nil)
            return
        }
        // One timer, for the first that is due; one already waking earlier looks at all of them.
        if let wakes, wakes <= next, task != nil { return }
        task?.cancel()
        wakes = next
        task = Task { [weak self] in
            try? await Task.sleep(until: next, tolerance: .seconds(1), clock: .continuous)
            guard !Task.isCancelled, let self else { return }
            self.fire()
        }
    }

    private func fire() {
        (task, wakes) = (nil, nil)
        let now = ContinuousClock.now
        for stall in ChatStall.allCases {
            guard let watch = watches[stall], due(stall, watch) <= now else { continue }
            watches[stall]?.told += 1
            watches[stall]?.last = now
            let lasted = watch.began.duration(to: now)
            stalled?(stall, Double(lasted.components.seconds), watch.told + 1)
        }
        arm()
    }
}
