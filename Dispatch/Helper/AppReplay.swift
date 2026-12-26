import DispatchCore
import DispatchLink
import Foundation
import os
#if DEBUG || DISPATCH_BENCHMARK
import DispatchWire

/// The app's side of captures (spec "Protocol": Swift does not implement captures; its own I/O goes to the helper as
/// protocol structures): every System operation is a `system.call` over the helper link. Recording, the app does it and
/// the call carries what came back (the helper's link recording keeps it, as every frame). Replay, the call carries only
/// what it asks and the helper replaying the recorded case (replay-peer) answers what the recording got: nothing runs.
/// Values the app makes and reads at once (its ids' seed, a clock, an identity) are recorded as `value.` calls and handed
/// back in a replay up front (`system.values`), each kind in recorded order. Streams are independent (spec: one per kind
/// and input): nothing here orders one operation against another.
enum AppReplay {
    /// A value as the app's I/O carries it: the generated binary value (SystemValue), bytes as bytes.
    static func encode(_ item: some Encodable) throws -> Api.SystemValue { try SystemValue.of(item).wire }
    static func decode<T: Decodable>(_ type: T.Type, _ value: Api.SystemValue) throws -> T { try SystemValue(value).decoded(type) }
    /// A value's bytes as a stream's input is told apart (its encoding: the same value, the same bytes).
    static func decode<T: Decodable>(_ type: T.Type, _ bytes: [UInt8]) throws -> T {
        guard let value = Api.SystemValue.decode(bytes) else { throw HelperFailure(code: "replay", message: "A recorded value does not read.") }
        return try decode(type, value)
    }
    /// What an operation without input asks with.
    struct Nothing: Codable, Equatable {}

    /// An error as a call records it, and as replay throws it again.
    struct Failure: Codable {
        let helper: HelperFailure?
        let domain: String
        let code: Int
        let message: String
        init(_ error: any Error) {
            helper = error as? HelperFailure
            let value = error as NSError
            domain = value.domain; code = value.code; message = value.localizedDescription
        }
        /// A cancellation is a CancellationError again (callers catch it by type; it has no NSError bridge).
        var error: any Error {
            if let helper { return helper }
            if domain == (CancellationError() as NSError).domain { return CancellationError() }
            return NSError(domain: domain, code: code, userInfo: [NSLocalizedDescriptionKey: message])
        }
    }

    /// A process as an operation's input: what runs, where.
    struct Launch: Codable, Equatable {
        let executable: String?
        let arguments: [String]
        let directory: String?
        #if canImport(AppKit)
        init(_ process: Process) {
            executable = process.executableURL?.path
            arguments = process.arguments ?? []
            directory = process.currentDirectoryURL?.path
        }
        #endif
    }

    /// Whether a case records (and replays by) the app's application edges: every case on the linked helper; on the
    /// stdio helper only the cases replays/applications.txt names (<TestFile>/<test>, one per line: the ones whose
    /// replay needs notify applications ordered before later answers). Debug builds only; release builds record none.
    #if DEBUG && (DISPATCH_LINKED_HELPER || os(iOS))
    private static func recordsApplications(_ folder: URL) -> Bool { true }
    #elseif DEBUG && os(macOS)
    private static func recordsApplications(_ folder: URL) -> Bool {
        let name = folder.deletingLastPathComponent().lastPathComponent + "/" + folder.lastPathComponent
        return applicationCases.contains(name)
    }
    private static let applicationCases: Set<String> = Set(((try? String(contentsOf: System.checkout
        .appendingPathComponent("replays/applications.txt"), encoding: .utf8)) ?? "")
        .split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty && !$0.hasPrefix("#") })
    #else
    private static func recordsApplications(_ folder: URL) -> Bool { false }
    #endif
    private static let lock = NSLock()
    /// The case: its folder (recording: where the helpers write their captures; replay: the recorded case), whether it
    /// replays, the app's helper start it is at, the ids' seed, the recorded values left per kind, the identities bound.
    private struct Case {
        let epoch: UInt64
        let folder: URL, replaying: Bool
        var start = 0, seed = UUID(), counts: [String: UInt64] = [:]
        var values: [Stream: [[UInt8]]] = [:], identities: [String: [UUID: UUID]] = [:]
        var sshProgressAliases: [Stream: Stream] = [:]
        var clock: Clock?
        /// Replay: how many of each I/O stream's calls the app made (system.call's `at`: the case's stream, not a link's),
        /// and how many the recording did (system.values).
        var asked: [Stream: UInt64] = [:], recorded: [Stream: UInt64] = [:]
        var failure: (any Error)?
        var aborting: Task<Void, Never>?
        var teardown: Task<Void, any Error>?
        var teardownQueued: Task<Void, Never>?
        var closed = false
        var recorder: UInt64?
        var observer: (@Sendable (UInt64, UInt64, UInt32, Int64, [UInt8]) -> Bool)?
        var binder: (@Sendable (UInt64, UInt64, OpaquePointer) -> Bool)?
        var observers: Set<String>?
        var applications = false
        /// Replay: the recording's applications are served by the recorder protocol (permits, check windows), as on the
        /// linked helper. A stdio case that records its edges echoes them instead: the peer releases what the recording
        /// has after an application's end once this replay's end comes.
        var controlled = false
        var callers = false
        var continuations = false
        var resumes: [String: UInt64] = [:]
        var echoing: Bool { replaying && applications && !controlled }
        var sources: [ObjectIdentifier: Binding] = [:]
        var registered: Set<UInt64> = []
        var ordinal: UInt64 = 0
        var active: [UInt64: Application] = [:]
        var begun: [UInt64: UInt64] = [:]
        var checks: [String: Check] = [:]
        var successful: [String: Window] = [:]
        init(folder: URL, replaying: Bool) {
            precondition(generation < .max)
            generation += 1; epoch = generation
            self.folder = folder; self.replaying = replaying
            applications = AppReplay.recordsApplications(folder)
            #if os(iOS)
            // Older phone captures have no application edges; only their recorded contract enables them in replay.
            if replaying { applications = false }
            #endif
        }
        var applicationsClosed = false
        var tasks: [UInt64: (task: Task<Void, Never>, submitted: OSAllocatedUnfairLock<[AsyncStream<Void>.Continuation]?>, accepted: Bool, entered: Bool, wake: CheckedContinuation<Bool, Never>?)] = [:]
        var task: UInt64 = 0
        /// The lifetimes it opened (`Ticket`), by their numbers.
        var tickets: [UInt64: Ticket] = [:], ticket: UInt64 = 0
    }
    nonisolated(unsafe) private static var generation: UInt64 = 0
    nonisolated(unsafe) private static var current: Case?
    /// Close completions belong to this actual case, including repeated runs of the same capture.
    static var epoch: UInt64? { lock.withLock { current?.epoch } }
    nonisolated(unsafe) private static var owning = false
    nonisolated(unsafe) private static var journal = false
    nonisolated(unsafe) private static var transfer: Task<Helper, any Error>?
    nonisolated(unsafe) private static var borrowed = 0
    nonisolated(unsafe) private static var returned: [CheckedContinuation<Void, Never>] = []
    nonisolated(unsafe) private static var halted = false
    nonisolated(unsafe) private static var rotating = false
    nonisolated(unsafe) private static var terminal = false
    nonisolated(unsafe) private static var pending = 0
    nonisolated(unsafe) private static var consumer: UInt64 = 0
    nonisolated(unsafe) private static var consumers: [UInt64: Task<Void, Never>] = [:]
    nonisolated(unsafe) private static var closing = false
    nonisolated(unsafe) private static var waiters: [Waiter] = []
    private struct Waiter { let final: Bool; let wake: CheckedContinuation<Void, Never> }
    /// A value's stream: its kind and input, as recorded.
    private struct Stream: Hashable { let kind: String, input: [UInt8] }
    /// Elapsed time may run within the current recorded step, never past a causal barrier.
    /// Extra timer reads do not consume a later clock observation or consult the wall clock.
    private struct Clock {
        var date: Date
        let steps: [Date?]
        var began = ContinuousClock.now
        var sent = 0, next = 0
        var completed: Set<Int> = []

        func read() -> Date {
            let elapsed = began.duration(to: .now).components
            let value = date.addingTimeInterval(Double(elapsed.seconds) + Double(elapsed.attoseconds) / 1e18)
            guard let end = steps.dropFirst(next).lazy.compactMap({ $0 }).first else { return value }
            return min(value, end)
        }

        mutating func reserve() -> Int { defer { sent += 1 }; return sent }

        mutating func finish(_ step: Int) throws {
            guard steps.indices.contains(step) else { throw HelperFailure(code: "replay", message: "An unrecorded clock step completed.") }
            completed.insert(step)
            for _ in 0... {
                guard next < steps.count, completed.remove(next) != nil else { break }
                if let value = steps[next] { date = value; began = .now }
                next += 1
            }
        }
    }
    @TaskLocal private static var suppressed = false
    @TaskLocal private static var applying: UInt64?
    @TaskLocal static var object: AppHelper.Objects.Key?
    /// Final fixture cleanup leaves the physical helper close to the case owner. Deliberate body shutdowns do not.
    @TaskLocal static var retiring = false
    @TaskLocal static var fixture = false
    @TaskLocal private static var finalizing = true
    @TaskLocal private static var holding = false

    #if DEBUG
    static var replaying: Bool { lock.withLock { current?.replaying } ?? (ProcessInfo.processInfo.environment["DISPATCH_APP_REPLAY"] != nil) }
    #else
    /// Release: the app never replays and records nothing (`begin` refuses).
    static var replaying: Bool { false }
    #endif
    static var controlled: Bool { replaying && lock.withLock { current?.controlled == true } }
    /// Whether work here is the replayed case's: a case replays and this is not `live` work (which runs as it does).
    static var replayed: Bool { replaying && !suppressed }
    /// Recording: where a helper started now writes its capture (the case's folder).
    static var capture: String? {
        lock.withLock { current.flatMap { $0.replaying ? nil : $0.folder.appendingPathComponent("helper-%p.rpl.zst").path } }
    }
    /// Replay: the recorded case and which of its helper starts the app's next start is.
    static func start() -> (case: URL, index: Int)? {
        lock.withLock {
            guard let at = current, at.replaying else { return nil }
            current?.start += 1
            return (at.folder, at.start)
        }
    }
    /// Recording: a helper the app started, before anything else reaches it, is told which of the case's starts it is
    /// (`value.start`, its link's first frame): a replay serves the app's n-th start from that link (replay-peer), in
    /// the order the app made them, whatever their pids or files.
    static func started(_ helper: Helper, replay index: Int? = nil, epoch: UInt64, recorder: Bool = false) async {
        var failure: (any Error)?
        guard !suppressed, let binding = lock.withLock({ () -> Binding? in
            guard let at = current else { return nil }
            let start: Int
            if at.replaying {
                guard let index else { return nil }
                start = index
            } else if let index { start = index } else { start = at.start; current?.start += 1 }
            let binding = Binding(start: UInt64(start), epoch: epoch, helper: helper, source: helper.source)
            current?.sources[ObjectIdentifier(helper.source)] = binding
            if recorder { current?.recorder = binding.start }
            if at.replaying && at.controlled {
                do { try register(binding) } catch { failure = error }
            }
            return binding
        }) else { return }
        if let failure { fail(failure) }
        if replaying {
            if lock.withLock({ current?.controlled == true }) { await outbox.flush() }
            // What the app already asked of each of its I/O streams, on the helpers before this one: the recording may
            // have taken an operation on this helper that this run asked of the one before, still current here.
            struct Asked: Encodable { let kind: String; let input: Data; let count: UInt64 }
            let asked = lock.withLock { (current?.asked ?? [:]).filter { !$0.key.kind.hasPrefix("observe.") }
                .map { Asked(kind: $0.key.kind, input: Data($0.key.input), count: $0.value) } }
            if !asked.isEmpty {
                do { _ = await helper.post(Api.Commands.SystemCall.self, .init(kind: "replay.asked", value: try encode(asked))) }
                catch { fail(error) }
            }
        } else {
            do {
                if lock.withLock({current?.recorder == nil || current?.recorder == binding.start}) {
                    _ = await helper.post(Api.Commands.SystemCall.self, .init(kind: "value.start", value: try encode(Nothing()), result: try encode(binding.start)))
                }
                if lock.withLock({ current?.applications == true && current?.registered.insert(binding.start).inserted == true }) {
                    let target=lock.withLock{current.flatMap{value in value.sources.values.first{$0.start==value.recorder}?.helper}} ?? helper
                    outbox.metadata(.init(kind: "replay.application.source", value: try encode(Generation(start: binding.start, epoch: epoch))), helper: target)
                }
            } catch { fail(error) }
        }
    }

    #if DEBUG
    static func observing(_ observer: @escaping @Sendable (UInt64, UInt64, UInt32, Int64, [UInt8]) -> Bool,
                          bind: @escaping @Sendable (UInt64, UInt64, OpaquePointer) -> Bool) {
        lock.withLock { current?.observer = observer; current?.binder = bind }
    }
    static func observing(linked owner: OpaquePointer, epoch: UInt64) -> (index: Int, observe: @Sendable (UInt32, Int64, [UInt8]) -> Void)? {
        let reserved=lock.withLock { () -> (Int,@Sendable (UInt64,UInt64,UInt32,Int64,[UInt8])->Bool,@Sendable (UInt64,UInt64,OpaquePointer)->Bool)? in
            guard let value=current,!value.replaying,let observer=value.observer,let bind=value.binder else{return nil}
            current?.start += 1;return (value.start,observer,bind)
        }
        guard let (index,observer,bind)=reserved else{return nil}
        if !bind(UInt64(index),epoch,owner) { fail(HelperFailure(code:"capture",message:"The linked source observer could not bind.")) }
        return (index,{ operation,value,bytes in
            if !observer(UInt64(index),epoch,operation,value,bytes){fail(HelperFailure(code:"capture",message:"The linked source observation failed."))}
        })
    }
    static func observing(process: Int32, epoch: UInt64) -> (index: Int, observe: @Sendable (UInt32, Int64, [UInt8]) -> Void)? {
        let reserved = lock.withLock { () -> (Int, @Sendable (UInt64, UInt64, UInt32, Int64, [UInt8]) -> Bool)? in
            guard let value = current, !value.replaying, let observer = value.observer else { return nil }
            current?.start += 1
            return (value.start, observer)
        }
        guard let (index, observer) = reserved else { return nil }
        if !observer(UInt64(index), epoch, 0, Int64(process), []) { fail(HelperFailure(code:"capture",message:"The process source observer could not bind.")) }
        return (index, { operation, value, bytes in
            if !observer(UInt64(index), epoch, operation, value, bytes) { fail(HelperFailure(code: "capture", message: "The independent transport observer failed.")) }
        })
    }
    #endif

    private struct Binding: Sendable {
        let start: UInt64, epoch: UInt64
        let helper: Helper
        let source: Helper.Source
    }
    /// The case's helpers a check holds and advances, in start order: every one the app started but the recorder, while it
    /// runs. An ended one keeps its binding (its late frames still name it) but takes no control calls any more.
    private static func business() -> [Binding] {
        (lock.withLock { current.map { at in at.sources.values.filter { $0.start != at.recorder } } } ?? []).filter(\.source.running).sorted { $0.start < $1.start }
    }

    /// The case lock also protects checking's snapshot and queue insertion. Generation and snapshot therefore reach
    /// the peer in the same order in which the binding became visible; awaiting its receipt happens after unlocking.
    private static func register(_ binding: Binding) throws {
        guard current?.registered.contains(binding.start) == false else { return }
        guard !closing else { throw HelperFailure(code: "closed", message: "A request arrived after the case finished its I/O.") }
        let target=current.flatMap{value in value.sources.values.first{$0.start==value.recorder}?.helper} ?? binding.helper
        let params=Api.SystemCallParams(kind: "replay.application.source", value: try encode(Generation(start: binding.start, epoch: binding.epoch)))
        pending += 1
        if !outbox.enqueue(params, helper: target, admitted: true) {
            pending -= 1
            throw HelperFailure(code: "replay", message: "The application recorder exceeded its queued metadata budget.")
        }
        current?.registered.insert(binding.start)
    }

    private struct Generation: Codable { let start: UInt64, epoch: UInt64 }
    struct Source: Codable, Hashable, Sendable { let start: UInt64, received: UInt64 }
    struct Scope: Codable, Hashable, Sendable {
        let consumer: String
        let epoch: UInt64, route: UInt64, object: UInt64
    }
    struct Application: Codable, Hashable, Sendable {
        let source: Source
        let ordinal: UInt64
        let scope: Scope
    }
    struct Received<Value: Sendable>: Sendable {
        let value: Value
        let application: Application?
        var coalesced: [Application] = []
        init(_ value: Value, application: Application?) { self.value = value; self.application = application }
        init(_ value: Value, consumer: String) {
            self.value = value
            if let object = AppReplay.object {
                application = input(Scope(consumer: consumer, epoch: object.epoch, route: object.route, object: UInt64(object.id)), receipt: Helper.Receipt.current)
            } else { application = nil }
        }
    }
    struct Batch: Sendable {
        let inputs: [Application]
        let coalesced: [Application]
        var last: Application? { inputs.last }
    }
    private struct Began: Codable {
        let source: Source
        let ordinal: UInt64
        let scope: Scope
        let inputs: [Application]
        let coalesced: [Application]
        init(_ batch: Batch) {
            let token = batch.inputs.last!
            source = token.source; ordinal = token.ordinal; scope = token.scope
            inputs = batch.inputs; coalesced = batch.coalesced
        }
    }
    static func input(_ scope: Scope, receipt: Helper.Receipt?) -> Application? { callback(scope, receipt: receipt).input }
    private static func callback(_ scope: Scope, receipt: Helper.Receipt?) -> (input: Application?, local: UInt64?) {
        guard let receipt else { return (nil, nil) }
        return lock.withLock {
            guard current?.closed == false, current?.applicationsClosed == false,
                  current?.applications == true,
                  let binding = current?.sources[ObjectIdentifier(receipt.source)], binding.epoch == scope.epoch else { return (nil, nil) }
            precondition(current!.ordinal < .max)
            current!.ordinal += 1
            return (Application(source: Source(start: binding.start, received: receipt.received), ordinal: current!.ordinal, scope: scope), nil)
        }
    }
    /// Native callbacks stay synchronous. Only the recorder queues begin/end; failure never changes the callback.
    static func observe<Value>(_ scope: Scope, receipt: Helper.Receipt?, _ body: () throws -> Value) rethrows -> Value {
        let batch = Batch(inputs: input(scope, receipt: receipt).map { [$0] } ?? [], coalesced: [])
        return try observe(batch, body)
    }
    static func observe<Value>(_ batch: Batch, _ body: () throws -> Value) rethrows -> Value {
        guard !replaying || lock.withLock({ current?.echoing == true }) else { return try body() }
        return try invoke(batch,body)
    }
    private static func invoke<Value>(_ batch: Batch, _ body: () throws -> Value) rethrows -> Value {
        guard let token = batch.last else { return try body() }
        edge(token, begin: true, batch: batch)
        defer { edge(token, begin: false) }
        return try body()
    }

    /// Permit before entering a model's synchronous callback, outside its actor/lock. A receipt is complete only
    /// after the source callback queued its input; coalescing prerequisites therefore read the queue after admission.
    static func permit(_ scope: Scope, receipt: Helper.Receipt?) async throws -> Application? {
        try await permit(input(scope, receipt: receipt))
    }
    static func permit(_ input: Application?, submitted: @escaping @Sendable () -> Void = {}) async throws -> Application? {
        guard controlled, let token = input else { return nil }
        let scope = token.scope
        let id = applying
        let answer = try await using { helper in
            try await helper.call(Api.Commands.SystemCall.self,
                .init(kind: "replay.application.begin", value: try encode(token)),
                numbered: { number in
                    helper.source.exclude(route: 0, call: number, received: { reply in
                        // Mark the actual received permit before resuming its asynchronous continuation. Close must
                        // not cancel an accepted callback merely because its task has not resumed on its actor yet.
                        if case .ok = reply.outcome, let id {
                            lock.withLock { current?.tasks[id]?.accepted = true }
                        }
                    })
                    submitted()
                })
        }
        guard let result = answer.result else { throw LinkError.malformed }
        let permitted = try decode(Application.self, result)
        guard permitted.scope == scope, let source = lock.withLock({ current?.sources.values.first { $0.start == permitted.source.start }?.source }) else {
            throw HelperFailure(code: "replay", message: "The application permit belongs to another consumer or helper lifetime.")
        }
        try await source.wait(until: permitted.source.received)
        return permitted
    }

    static func applied(_ token: Application?) async throws {
        guard let token else { return }
        await outbox.flush()
        _ = try await using { helper in
            try await helper.call(Api.Commands.SystemCall.self,
                .init(kind: "replay.application.end", value: try encode(token)),
                numbered: { helper.source.exclude(route: 0, call: $0) })
        }
    }
    /// The dispatcher is the model's existing executor. Native execution stays inside the original callback;
    /// replay requests permission outside the model lock, then dispatches the same whole callback once.
    static func apply(_ scope: Scope, receipt: Helper.Receipt? = Helper.Receipt.current,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      _ body: @escaping @Sendable () -> Void) {
        let (input, local) = callback(scope, receipt: receipt)
        let batch = Batch(inputs: input.map { [$0] } ?? [], coalesced: [])
        apply(batch, enqueue: enqueue, local: local, prepare: { body })
    }
    static func apply(_ batch: Batch,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      completed: @escaping @Sendable (Bool) -> Void = { _ in },
                      _ body: @escaping @Sendable () -> Void) {
        apply(batch, enqueue: enqueue, completed: completed, prepare: { body })
    }
    static func apply(_ batch: Batch,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      completed: @escaping @Sendable (Bool) -> Void = { _ in },
                      local: UInt64? = nil,
                      prepare: @escaping @Sendable () -> (@Sendable () -> Void)) {
        if controlled && !batch.inputs.isEmpty {
            let accepted=lock.withLock { () -> Bool in
                guard let current, !current.closed, !current.applicationsClosed, !closing, !halted,
                      batch.inputs.allSatisfy({ token in current.sources.values.contains { $0.start == token.source.start && $0.epoch == token.scope.epoch } }) else { return false }
                pending += 1
                return true
            }
            guard accepted else { completed(false); return }
            defer { complete(true) }
            let body=prepare()
            invoke(batch,body)
            completed(true)
            return
        }
        if controlled, lock.withLock({ current?.applicationsClosed == true }) { completed(false); return }
        guard local != nil || (controlled && !batch.inputs.isEmpty) else {
            let body = prepare()
            observe(batch, body)
            completed(true)
            return
        }
        let input = batch.inputs.first
        lock.withLock {
            guard current?.applicationsClosed == false,
                  local == nil || (local == current?.epoch && current?.closed == false && current?.replaying == true && current?.controlled == true) else { completed(false); return }
            precondition(current!.task < .max)
            current!.task += 1
            let id = current!.task
            let submission = OSAllocatedUnfairLock<[AsyncStream<Void>.Continuation]?>(initialState: [])
            let task = Task {
                var changed = false
                defer {
                    release(submission)
                    _ = lock.withLock { current?.tasks.removeValue(forKey: id) }
                    completed(changed)
                }
                do {
                    let token = try await $applying.withValue(id) { try await permit(input, submitted: { release(submission) }) }
                    try Task.checkCancellation()
                    lock.withLock { current?.tasks[id]?.accepted = true }
                    let entered = await withCheckedContinuation { completed in
                        let queued = lock.withLock { () -> Bool in
                            guard current?.applicationsClosed == false, current?.tasks[id] != nil else { return false }
                            current?.tasks[id]?.wake = completed
                            return true
                        }
                        guard queued else { completed.resume(returning: false); return }
                        enqueue {
                            let wake = lock.withLock { () -> CheckedContinuation<Bool, Never>? in
                                guard current?.applicationsClosed == false, let wake = current?.tasks[id]?.wake else { return nil }
                                current?.tasks[id]?.wake = nil
                                current?.tasks[id]?.entered = true
                                return wake
                            }
                            guard let wake else { return }
                            let body = prepare()
                            if let token { edge(token, begin: true) }
                            body()
                            if let token { edge(token, begin: false) }
                            wake.resume(returning: true)
                        }
                    }
                    guard entered else { throw CancellationError() }
                    changed = true
                    try await applied(token)
                } catch {
                    if !(error is CancellationError && lock.withLock({ current?.applicationsClosed == true })) { fail(error) }
                }
            }
            current!.tasks[id] = (task, submission, false, false, nil)
        }
    }

    struct Frontier: Codable, Sendable {
        let start: UInt64, received: UInt64, admitted: UInt64, applied: UInt64
        let active: [UInt64]
    }
    private struct Action: Encodable {
        let kind: String, input: Data, index: UInt64
        let before: [Frontier]
    }
    private struct Caller: Encodable {
        let source: Source, epoch: UInt64, route: UInt64, call: UInt64, owner: String
        let parent: Source?
    }
    @TaskLocal private static var caller: String = ""

    /// Capture the task's check before crossing the helper actor. Numbering is the real wire admission: another
    /// source may deliver this fact later, so replay holds that request until the independent recorder names it.
    static func numbered(_ helper: Helper, route: UInt64, name: String,
                         then numbered: @escaping @Sendable (UInt64) -> Void) -> @Sendable (UInt64) -> Void {
        let owner = caller
        let receipt = Helper.Receipt.current
        return { number in
            if !name.hasPrefix("system.") {
                do {
                    try lock.withLock {
                        guard let at = current, at.callers, !suppressed,
                              let binding = at.sources[ObjectIdentifier(helper.source)], binding.start != at.recorder,
                              let target = at.sources.values.first(where: { $0.start == at.recorder })?.helper else { return }
                        let parent: Source? = try receipt.flatMap { receipt in
                            guard let origin = at.sources[ObjectIdentifier(receipt.source)] else {
                                throw HelperFailure(code: "capture", message: "The caller's input source belongs to another case.")
                            }
                            return origin.start == at.recorder ? nil : Source(start: origin.start, received: receipt.received)
                        }
                        let fact = Caller(source: Source(start: binding.start, received: helper.source.frontier.received),
                                          epoch: binding.epoch, route: route, call: number, owner: owner, parent: parent)
                        let params = Api.SystemCallParams(kind: "replay.application.caller", value: try encode(fact))
                        pending += 1
                        if !outbox.enqueue(params, helper: target, admitted: true) {
                            pending -= 1
                            throw HelperFailure(code: "capture", message: "The caller fact exceeded its recorder budget.")
                        }
                    }
                } catch { fail(error) }
            }
            numbered(number)
        }
    }
    private struct Check {
        let name: String
        let before: [Frontier]
        var applications: [Application] = []
    }
    private struct Opening: Codable { let name: String, owner: String }
    private struct Checking: Codable { let name: String, owner: String, before: [Frontier] }
    private struct Marker: Codable { let start: UInt64, call: UInt64 }
    private struct Finished: Codable { let starts: UInt64 }
    private struct Completion: Codable { let name: String, owner: String, marker: Marker }
    private struct Window: Codable {
        let before: [Frontier], after: [Frontier]
        let applications: [Application]
    }

    private struct Continuation: Encodable {
        let name: String, index: UInt64
        let before: [Frontier]
    }

    /// The predicate's snapshot precedes its asynchronous marker reply. Record the actual return separately:
    /// background work admitted in that gap must exist before the caller can cancel it on its next line.
    nonisolated(nonsending) private static func continued(_ name: String) async throws {
        let replay = controlled
        let fact = try lock.withLock { () throws -> Api.SystemCallParams? in
            guard let at = current, at.continuations, !suppressed, !closing, !halted else { return nil }
            let index = at.resumes[name, default: 0]
            current?.resumes[name] = index + 1
            let params = Api.SystemCallParams(kind: "replay.application.continuation",
                value: try encode(Continuation(name: name, index: index, before: replay ? [] : snapshot())))
            if !replay {
                pending += 1
                if !outbox.enqueue(params, helper: nil, admitted: true) {
                    pending -= 1
                    throw HelperFailure(code: "capture", message: "The continuation fact exceeded its recorder budget.")
                }
            }
            return params
        }
        guard replay, let fact else { return }
        await outbox.flush()
        let helper = try await using { helper in
            _ = try await helper.call(Api.Commands.SystemCall.self, fact, numbered: { helper.source.exclude(route: 0, call: $0) })
            return helper
        }
        // Each source's FIFO reply certifies that its recorded inputs were actually read, not merely emitted.
        for source in business() {
            _ = try await source.helper.call(Api.Commands.SystemCall.self, fact, numbered: { source.source.exclude(route: 0, call: $0) })
        }
        try lock.withLock {
            guard let at = current, !closing, !halted else { throw LinkError.lost }
            let end = Api.SystemCallParams(kind: "replay.application.continuation.end", value: fact.value)
            pending += 1
            if !outbox.enqueue(end, helper: helper, admitted: true, turn: at.epoch) {
                pending -= 1
                throw HelperFailure(code: "replay", message: "The continuation exceeded its recorder budget.")
            }
        }
    }

    private static func snapshot() -> [Frontier] {
        (current.map { value in value.sources.values.filter { $0.start != value.recorder } } ?? []).sorted { $0.start < $1.start }.map { binding in
            let cut = binding.source.frontier
            return Frontier(start: binding.start, received: cut.received, admitted: cut.admitted,
                applied: current?.begun[binding.start] ?? 0,
                active: (current.map { Array($0.active.values) } ?? []).filter { $0.source.start == binding.start }.map(\.ordinal).sorted())
        }
    }

    /// This lock is also the recorder's enqueue order. A successful check sees an actual edge prefix, including
    /// overlapping callbacks, rather than a vector assembled from receive counters or asynchronous ACK timings.
    private static func edge(_ token: Application, begin: Bool, batch: Batch? = nil) {
        let params: Api.SystemCallParams?
        do {
            if replaying { params = .init(kind: begin ? "replay.application.started" : "replay.application.end", value: try encode(token)) }
            else if begin { params = .init(kind: "replay.application.begin", value: try encode(Began(batch!))) }
            else { params = .init(kind: "replay.application.end", value: try encode(token)) }
        } catch { fail(error); return }
        lock.withLock {
            if begin {
                current?.active[token.ordinal] = token
                let previous = current?.begun[token.source.start] ?? 0
                current?.begun[token.source.start] = max(previous, token.ordinal)
            } else { current?.active.removeValue(forKey: token.ordinal) }
            for owner in current.map({ Array($0.checks.keys) }) ?? [] {
                if current?.checks[owner]?.applications.contains(token) == false { current?.checks[owner]?.applications.append(token) }
            }
            if let params {
                pending += 1
                if !outbox.enqueue(params, helper: nil, admitted: true) {
                    pending -= 1
                    if current?.failure == nil { current?.failure = HelperFailure(code: "capture", message: "The application recorder exceeded its queued metadata budget.") }
                }
            }
        }
    }

    static func check(_ name: String) -> String? {
        guard lock.withLock({ current?.applications == true && current?.applicationsClosed == false }),
              let owner = made("application.check." + name)?.uuidString else { return nil }
        do { outbox.metadata(.init(kind: "replay.check.open", value: try encode(Opening(name: name, owner: owner)))) }
        catch { fail(error) }
        return owner
    }
    static func open(_ owner: String?, name: String) async throws {
        guard let owner, controlled else { return }
        await outbox.flush()
        let generation = try lock.withLock { () throws -> UInt64 in
            guard let current, !current.closed, !current.applicationsClosed, !closing else { throw LinkError.lost }
            return current.epoch
        }
        _ = try await using { helper in
            try await helper.call(Api.Commands.SystemCall.self,
                .init(kind: "replay.check.open", value: try encode(Opening(name: name, owner: owner))),
                numbered: { helper.source.exclude(route: 0, call: $0) })
        }
        for source in business() {
            try Task.checkCancellation()
            guard lock.withLock({ current?.epoch == generation && current?.closed == false && current?.applicationsClosed == false && !closing && !halted }), source.source.running else { throw LinkError.lost }
            _ = try await source.helper.call(Api.Commands.SystemCall.self,
                .init(kind: "replay.check.open", value: try encode(Opening(name: name, owner: owner))),
                numbered: { source.source.exclude(route: 0, call: $0) })
        }
        try await drain(owner, name: name, generation: generation)
    }

    private static func release(_ submission: OSAllocatedUnfairLock<[AsyncStream<Void>.Continuation]?>) {
        let waiting = submission.withLock { state in let waiting = state ?? []; state = nil; return waiting }
        for waiter in waiting { waiter.finish() }
    }

    /// FIFO source acknowledgements bound the queued work; the recorder acknowledgement then bounds its permits.
    private static func drain(_ owner: String, name: String, generation: UInt64) async throws {
        let queued = try lock.withLock { () throws -> [Task<Void, Never>] in
            guard current?.epoch == generation, current?.closed == false, current?.applicationsClosed == false, !closing, !halted else { throw LinkError.lost }
            return Array(consumers.values)
        }
        for task in queued { await task.value; try Task.checkCancellation() }
        let tasks = try lock.withLock { () throws -> [UInt64: (task: Task<Void, Never>, submitted: OSAllocatedUnfairLock<[AsyncStream<Void>.Continuation]?>)] in
            guard let current, current.epoch == generation, !current.closed, !current.applicationsClosed, !closing, !halted else { throw LinkError.lost }
            return current.tasks.mapValues { ($0.task, $0.submitted) }
        }
        for entry in tasks.values {
            let submission = AsyncStream<Void> { waiter in
                let done = entry.submitted.withLock { state in
                    guard state != nil else { return true }
                    state!.append(waiter); return false
                }
                if done { waiter.finish() }
            }
            for await _ in submission {}
            try Task.checkCancellation()
        }
        guard lock.withLock({ current?.epoch == generation && current?.closed == false && current?.applicationsClosed == false && !closing && !halted }) else { throw LinkError.lost }
        _ = try await using { helper in
            try await helper.call(Api.Commands.SystemCall.self,
                .init(kind: "replay.check.open", value: try encode(Opening(name: name, owner: owner))),
                numbered: { helper.source.exclude(route: 0, call: $0) })
        }
        try Task.checkCancellation()
        let accepted = try lock.withLock { () throws -> [Task<Void, Never>] in
            guard current?.epoch == generation, current?.closed == false, current?.applicationsClosed == false, !closing, !halted else { throw LinkError.lost }
            return tasks.compactMap { id, entry in current?.tasks[id]?.accepted == true ? entry.task : nil }
        }
        for task in accepted { await task.value; try Task.checkCancellation() }
        await withCheckedContinuation { wake in DispatchQueue.main.async { wake.resume() } }
        try Task.checkCancellation()
        guard lock.withLock({ current?.epoch == generation && current?.closed == false && current?.applicationsClosed == false && !closing && !halted }) else { throw LinkError.lost }
    }

    /// Every attempt observes a fresh before cut. Failed attempts discard only this check's snapshots, never the
    /// actual streamed application facts. Distinct same-label waits retain independent owners.
    static func checking(_ owner: String?, name: String) {
        guard let owner else { return }
        do {
            try lock.withLock {
                let before = snapshot()
                current?.checks[owner] = Check(name: name, before: before)
                if current?.replaying == true {
                    let params = Api.SystemCallParams(kind: "replay.check.started", value: try encode(Checking(name: name, owner: owner, before: before)))
                    pending += 1
                    if !outbox.enqueue(params, helper: nil, admitted: true) {
                        pending -= 1
                        if current?.failure == nil { current?.failure = HelperFailure(code: "replay", message: "The application recorder exceeded its queued metadata budget.") }
                    }
                }
            }
        } catch { fail(error) }
    }
    static func advance(_ owner: String?, name: String) async throws {
        guard controlled, let owner else { return }
        await outbox.flush()
        try await open(owner,name:name)
        let generation=try lock.withLock { () throws -> UInt64 in
            guard let current,!current.closed,!current.applicationsClosed,!closing,!halted else { throw LinkError.lost }
            return current.epoch
        }
        for source in business() {
            guard lock.withLock({ current?.epoch==generation && current?.closed==false && current?.applicationsClosed==false && !closing && !halted }),source.source.running else { throw LinkError.lost }
            _ = try await source.helper.call(Api.Commands.SystemAdvance.self,.init(),numbered:{source.source.exclude(route:0,call:$0)})
        }
        try await open(owner,name:name)
    }
    static func checked(_ owner: String?) {
        if let owner { lock.withLock { current?.checks.removeValue(forKey: owner); current?.successful.removeValue(forKey: owner) } }
    }
    static func succeeded(_ owner: String?) {
        if controlled { return }
        guard let owner else { return }
        lock.withLock {
            guard let check = current?.checks.removeValue(forKey: owner) else { return }
            let after = snapshot()
            current?.successful[owner] = Window(before: check.before, after: after, applications: check.applications)
        }
    }

    private static func closeApplications() async {
        let (tasks, queued) = lock.withLock {
            current?.applicationsClosed = true
            let tasks = current.map { Array($0.tasks.values) } ?? []
            let queued = tasks.filter { !$0.entered }.compactMap(\.wake)
            for id in current.map({ Array($0.tasks.keys) }) ?? [] where current?.tasks[id]?.entered == false {
                current?.tasks[id]?.wake = nil
            }
            return (tasks, queued)
        }
        // A queued callback can outlive its canceled reservation. Resolve its continuation now; when the original
        // executor eventually runs it, the absent wake prevents both a mutation and a second completion.
        for wake in queued { wake.resume(returning: false) }
        for entry in tasks where !entry.entered { entry.task.cancel() }
        for entry in tasks { await entry.task.value }
    }

    /// The case's failure (a replay that diverged), as the test reports it.
    static var failed: (any Error)? { lock.withLock { current?.failure } }

    /// The next case may replace only a completed transaction.
    static func reset() throws {
        try lock.withLock {
            guard current == nil || current?.closed == true else {
                throw HelperFailure(code: "replay", message: "another case is still active")
            }
            precondition(!rotating)
            current = nil
            terminal = false
            owning = true
            journal = false
            transfer = nil
        }
        resume()
    }

    /// A new runtime/case explicitly opens another helper lifetime; lazy I/O cannot reopen a stopped one.
    static func resume() {
        lock.withLock {
            precondition(current?.closed != true && !terminal && !rotating)
            precondition(!closing || halted)
            closing = false
            halted = false
        }
    }

    static func seal() {
        lock.withLock { terminal = true }
    }

    /// Notifications already read own their actor handoff until the receiving model handled them.
    @discardableResult
    static func receive(_ body: @escaping @Sendable () async -> Void) -> Task<Void, Never> {
        lock.withLock {
            consumer += 1
            let id = consumer
            let task = Task {
                defer { _ = lock.withLock { consumers.removeValue(forKey: id) } }
                await body()
            }
            consumers[id] = task
            return task
        }
    }

    /// Only work already accepted: a future notification may itself wait for this test's next checkpoint.
    static func settle() async {
        let tasks = lock.withLock {
            Array(consumers.values) + (current.map { $0.tasks.values.filter(\.accepted).map(\.task) } ?? [])
        }
        for task in tasks { await task.value }
        await withCheckedContinuation { wake in DispatchQueue.main.async { wake.resume() } }
    }

    /// A predicate may itself need inputs inside its captured window before it can return false. Drive that same
    /// bounded window while it awaits I/O; a synchronous model read and a metadata-free case keep their usual path.
    @MainActor static func evaluate(_ owner: String?, name: String, _ condition: @MainActor () async throws -> Bool) async throws -> Bool {
        guard let owner else { return try await condition() }
        guard controlled else { return try await $caller.withValue(owner) { try await condition() } }
        @MainActor final class Progress { var finished = false }
        let progress = Progress()
        @MainActor @Sendable func read() async throws -> Bool {
            defer { progress.finished = true }
            return try await $caller.withValue(owner) { try await condition() }
        }
        async let result = read()
        while !progress.finished { try await advance(owner, name: name) }
        return try await result
    }

    static func beginStop() {
        lock.withLock {
            precondition(!rotating)
            rotating = true
        }
    }

    static func endStop(rotate: Bool) {
        lock.withLock {
            precondition(rotating)
            rotating = false
            if rotate && !terminal { closing = false; halted = false }
        }
    }

    static func rotate() {
        lock.withLock {
            if !rotating && !terminal { closing = false; halted = false }
        }
    }

    static var stopped: Bool {
        get { lock.withLock { halted } }
        set { lock.withLock { halted = newValue } }
    }

    /// Every admitted request completes before final close. No late work escapes into a live helper.
    static func request() throws -> Bool {
        try lock.withLock {
            if current?.replaying == true, let failure = current?.failure { throw failure }
            guard !closing else {
                let error = HelperFailure(code: "closed", message: "A request arrived after the case finished its I/O.")
                if current?.failure == nil { current?.failure = error }
                throw error
            }
            pending += 1
            return true
        }
    }

    /// Nonthrowing owners decline new work when admission fails; accepted work keeps its original completion.
    static func admit() -> Bool? {
        do { return try request() }
        catch { fail(error); return nil }
    }

    static func complete(_ admitted: Bool) {
        guard admitted else { return }
        let waiters = lock.withLock { () -> [Waiter] in
            precondition(pending > 0)
            pending -= 1
            guard pending == 0, !self.waiters.isEmpty else { return [] }
            if self.waiters.contains(where: { $0.final }) { closing = true }
            let result = self.waiters
            self.waiters = []
            return result
        }
        for waiter in waiters { waiter.wake.resume() }
    }

    static func drain(final: Bool = true) async {
        await withCheckedContinuation { waiter in
            lock.withLock {
                if pending == 0 { if final { closing = true }; waiter.resume() }
                else { waiters.append(Waiter(final: final, wake: waiter)) }
            }
        }
    }

    static var closed: Bool { lock.withLock { current?.closed == true } }

    /// The case borrows the runtime's link until an explicit backend stop transfers the lease.
    /// Its recorder then survives that backend, through the case's assertions and fixture cleanup.
    nonisolated(nonsending) static func using<Value>(_ body: (Helper) async throws -> Value) async throws -> Value {
        let admitted = try request()
        defer { complete(admitted) }
        let transfer = lock.withLock { () -> Task<Helper, any Error>? in
            if let transfer = self.transfer { return transfer }
            borrowed += 1
            return nil
        }
        defer {
            if transfer == nil {
                let waiting = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
                    borrowed -= 1
                    guard borrowed == 0 else { return [] }
                    let waiting = returned; returned = []
                    return waiting
                }
                for waiter in waiting { waiter.resume() }
            }
        }
        let helper: Helper
        if let transfer { helper = try await transfer.value }
        else if lock.withLock({ current?.recorder != nil }) { helper = try await AppHelper.journal.helper(recording: true) }
        else if let link = AppHelper.shared.link { helper = link }
        else { helper = try await AppHelper.shared.helper(recording: true) }
        return try await body(helper)
    }

    static func relinquish() async {
        await withCheckedContinuation { waiter in
            lock.withLock {
                if borrowed == 0 { waiter.resume() }
                else { returned.append(waiter) }
            }
        }
    }

    static func handoff(after backend: Task<Int32?, Never>) {
        lock.withLock {
            guard owning, !closing, !journal else { return }
            journal = true
            transfer = Task {
                _ = await backend.value
                return try await AppHelper.journal.helper()
            }
        }
    }

    static func transferred() async {
        guard let transfer = lock.withLock({ self.transfer }) else { return }
        do { _ = try await transfer.value }
        catch { fail(error) }
    }

    /// A case begins before anything of it runs (spec: replays start before any I/O): recorded into `url`, or replayed
    /// from the recorded case in `url` (its values asked of its first helper start).
    static func begin(url: URL, replaying: Bool) async throws {
        #if !DEBUG
        throw HelperFailure(code: "replay", message: "app capture and replay exist only in Debug builds")
        #endif
        guard await !AppHelper.shared.running() else { throw HelperFailure(code: "replay", message: "a helper outside the case is running") }
        try lock.withLock {
            guard current == nil else { throw HelperFailure(code: "replay", message: "another case is still active") }
            current = Case(folder: url, replaying: replaying)
        }
        do {
            // The journal recorder (the app's observed sources, observed-app.rpl.zst) is the linked helper's: the stdio
            // helper's cases record their edges on their own links.
            #if DEBUG && (DISPATCH_LINKED_HELPER || os(iOS))
            if !replaying && recordsApplications(url) {
                let recorder = try await AppHelper.journal.helper(recording: true)
                struct Role: Encodable { let version = 2; let observer = "observed-app.rpl.zst" }
                _ = try await recorder.call(Api.Commands.SystemCall.self, .init(kind: "value.recorder", result: try encode(Role())))
                _ = try await recorder.call(Api.Commands.SystemCall.self, .init(kind: "replay.application.callers.1", value: try encode(UInt64(1))))
                _ = try await recorder.call(Api.Commands.SystemCall.self, .init(kind: "replay.application.continuations.1", value: try encode(UInt64(1))))
                lock.withLock { current?.callers = true; current?.continuations = true }
            }
            #endif
            if replaying {
                let recorded = try await using { try await $0.call(Api.Commands.SystemValues.self, .init()) }
                let recorder = recorded.kinds.contains("value.recorder")
                if recorder {
                    guard let source = lock.withLock({ current?.sources.values.first { $0.start == 0 } }) else { throw LinkError.lost }
                    _ = try await AppHelper.journal.helper(epoch: source.epoch, recording: true, taking: source.helper)
                    lock.withLock { current?.recorder = source.start }
                }
                try lock.withLock {
                    var origin: Date?
                    var steps: [Date?] = []
                    for (at, kind) in recorded.kinds.enumerated() {
                        if kind == "replay.application.contract" {
                            guard recordsApplications(url) else { throw HelperFailure(code: "replay", message: "This capture needs the selected linked replay runtime.") }
                            current?.applications = true; current?.controlled = true
                            continue
                        }
                        if kind == "replay.application.observers.1" {
                            current?.observers = Set(try decode([String].self, recorded.outputs[at]))
                            continue
                        }
                        if kind == "replay.application.callers.1" {
                            current?.callers = true
                            continue
                        }
                        if kind == "replay.application.continuations.1" {
                            current?.continuations = true
                            continue
                        }
                        if kind == "replay.clock.start" {
                            origin = try decode(Date.self, recorded.outputs[at])
                            continue
                        }
                        if kind == "replay.clock.step" {
                            steps.append(try decode(Date?.self, recorded.outputs[at]))
                            continue
                        }
                        let stream = Stream(kind: kind, input: recorded.inputs[at])
                        #if os(macOS)
                        if let migrated = SSHBootstrapReplayMigration.input(kind: kind, stream.input) {
                            let alias = Stream(kind: kind, input: migrated)
                            if let existing = current?.sshProgressAliases.updateValue(stream, forKey: alias), existing != stream {
                                throw HelperFailure(code: "replay", message: "SSH progress migration has ambiguous input for " + kind)
                            }
                        }
                        #endif
                        if kind.hasPrefix("value.") { current?.values[stream, default: []].append(recorded.outputs[at]) }
                        // The replay's own edges are the replaying helper's to match, not calls the app owes.
                        else if !kind.hasPrefix("replay.") { current?.recorded[stream, default: 0] += 1 }
                    }
                    if let origin { current?.clock = Clock(date: origin, steps: steps) }
                }
            }
            if lock.withLock({ current?.applications == true && current?.echoing == false }) {
                try lock.withLock {
                    for source in current.map({ Array($0.sources.values) }) ?? [] { try register(source) }
                }
                await outbox.flush()
                if let error = failed { throw error }
            }
            let seed = made(kind: "seed") { UUID().uuidString }
            lock.withLock { current?.seed = UUID(uuidString: seed) ?? UUID() }
        } catch {
            fail(error)
            defer { lock.withLock { current = nil } }
            try await finish()
            throw error
        }
    }

    /// What the app sent so far has reached its helper.
    static func flush() async { await outbox.flush() }

    /// Where a test goes on after its own pause (`name`: its file and line): recording, the link gets it after what the
    /// app sent before; replaying, the helper answers once the app did everything the recording did before it, so the
    /// test goes on where the recording's did. Outside a case, nothing.
    @MainActor static func step(_ name: String, check owner: String? = nil) async throws {
        // Outside a case not even admission: a finished case's close refuses requests (`closing` stays set until the
        // next case begins), and a step there asks nothing of a helper. A captured case stays `current`, closed, until
        // the next case's reset: closed is outside it too.
        guard lock.withLock({ current.map { !$0.closed } ?? false }) else { return }
        let admitted = try request()
        defer { complete(admitted) }
        guard !suppressed, lock.withLock({ current }) != nil else { return }
        let application=controlled
        await outbox.flush()
        if application, let owner {
            let generation=try lock.withLock { () throws -> UInt64 in
                guard let current,!closing,!halted,current.checks[owner] != nil else {throw LinkError.lost}
                return current.epoch
            }
            let consumption=try await using { helper in
                let (numbers,numbered)=AsyncStream<UInt64>.makeStream()
                let marker=Task { defer { numbered.finish() };try await step(name,helper:helper,numbered:{helper.source.exclude(route:0,call:$0);numbered.yield($0)}) }
                do {
                    var numbers=numbers.makeAsyncIterator()
                    guard let number=await numbers.next() else { try await marker.value;throw LinkError.lost }
                    guard let start=lock.withLock({current?.sources[ObjectIdentifier(helper.source)]?.start}) else {throw LinkError.lost}
                    let params=Api.SystemCallParams(kind:"replay.check",value:try encode(Completion(name:name,owner:owner,marker:Marker(start:start,call:number))))
                    let wake: @Sendable (Helper) async throws -> Void = { target in
                        guard lock.withLock({current?.epoch==generation && current?.checks[owner] != nil && !closing && !halted && current?.sources[ObjectIdentifier(target.source)] != nil}),target.source.running else {throw LinkError.lost}
                        _ = try await target.call(Api.Commands.SystemCall.self,params,numbered:{target.source.exclude(route:0,call:$0)})
                    }
                    if lock.withLock({current?.recorder != start}) { try await wake(helper) }
                    for source in business() where source.start != start {try await wake(source.helper)}
                    try await drain(owner, name: name, generation: generation)
                    let window=try lock.withLock { () throws -> Window in
                        guard current?.epoch==generation,let check=current?.checks.removeValue(forKey:owner) else {throw LinkError.lost}
                        return Window(before:check.before,after:snapshot(),applications:check.applications)
                    }
                    outbox.metadata(.init(kind:"replay.check",value:params.value,result:try encode(window)))
                    await outbox.flush()
                    try await marker.value
                    return (helper,Api.SystemCallParams(kind:"replay.check.end",value:params.value))
                } catch {marker.cancel();_ = try? await marker.value;throw error}
            }
            try lock.withLock {
                guard current?.epoch==generation,current?.closed==false,current?.applicationsClosed==false,!closing,!halted else {throw LinkError.lost}
                pending += 1
                if !outbox.enqueue(consumption.1,helper:consumption.0,admitted:true,turn:generation){
                    pending -= 1
                    throw HelperFailure(code:"replay",message:"The application recorder exceeded its queued metadata budget.")
                }
            }
            // The recording's `test.resumed` is owed here too: the replay holds the case's close until it came.
            resumed()
            // Old captures continue on this actor turn; newer ones also own the gap before the caller resumes.
            try await continued("step." + name)
            return
        }
        try await using { helper in
            try await step(name, helper: helper, numbered: { number in
                guard let owner else { return }
                let recorded = lock.withLock { () -> (UInt64, Window)? in
                    guard let source = current?.sources[ObjectIdentifier(helper.source)],
                          let window = current?.successful.removeValue(forKey: owner) else { return nil }
                    return (source.start, window)
                }
                guard let (start, window) = recorded else { fail(LinkError.malformed); return }
                do {
                    outbox.metadata(.init(kind: "replay.check",
                        value: try encode(Completion(name: name, owner: owner, marker: Marker(start: start, call: number))),
                        result: try encode(window)))
                } catch { fail(error) }
            })
            // Once the runtime's stop handed the case's lease to the journal helper (`handoff`), the runtime's next helper
            // carries the app's work on a link of its own: the step goes there too, so its replay holds what that link
            // recorded after the step until the test got here (the journal's link alone orders nothing on it). A helper
            // still starting gets it once started: the new runtime starts it on its own time (its catalog), and a step
            // that came while its process launched found no link, so the link's replay held what followed the step
            // forever, where the recording's start had been quicker than the test.
            if lock.withLock({ journal }) {
                var business = AppHelper.shared.link
                if business == nil, let start = AppHelper.shared.launching { business = try? await start.value }
                if let business, business !== helper, business === AppHelper.shared.link {
                    _ = try await business.call(Api.Commands.SystemStep.self, .init(name: name))
                }
            }
        }
        resumed()
        try await continued("step." + name)
    }

    /// Where the test went on from its step: `test.resumed`, an action of the case's own I/O, sent once this turn of the
    /// main actor (the test's synchronous code up to its next wait) ran. Capture records it where the helper read it; a
    /// replay's helper holds what it recorded after it until the app sends it again (an action holds what follows it), so a
    /// notification the recording got after the test went on is handled after the test's code here too, never in the
    /// burst with the step's answer. A recording made before it has none (`unrecorded`): nothing waits for it.
    private static func resumed() {
        guard let admitted = try? request() else { return }
        Task { @MainActor in
            defer { complete(admitted) }
            do { _ = try await call("test.resumed", Nothing()) { true } }
            catch let failure as HelperFailure where failure.code == "unrecorded" {}
            catch { fail(error) }
        }
    }

    /// On its caller's executor (a test's main actor): the answer's continuation needs no thread of the cooperative pool,
    /// which synchronous replay queries waiting on the link may all hold while the replaying helper holds what follows.
    nonisolated(nonsending) private static func step(_ name: String, helper: Helper, numbered: @escaping @Sendable (UInt64) -> Void = { _ in }) async throws {
        let position = OSAllocatedUnfairLock(initialState: Int?.none)
        _ = try await helper.call(Api.Commands.SystemStep.self, .init(name: name), numbered: { number in
            let step = lock.withLock { current?.clock?.reserve() }
            position.withLock { $0 = step }
            numbered(number)
        })
        if let step = position.withLock({ $0 }) { try lock.withLock { try current?.clock?.finish(step) } }
    }

    /// The case's one final barrier, requested before cleanup can wait for work the peer gives after it.
    @discardableResult
    static func teardown() -> Task<Void, any Error> {
        lock.withLock {
            if let task = current?.teardown { return task }
            // Own admission before scheduling: final stop must wait for the actual barrier reply.
            let admitted = current != nil && !closing
            if admitted { pending += 1 }
            let (queued, signal) = AsyncStream<Void>.makeStream()
            let ready = Task { for await _ in queued { break } }
            let task = Task {
                defer { signal.finish(); complete(admitted) }
                guard !suppressed, lock.withLock({ current }) != nil else { return }
                await outbox.flush()
                guard (lock.withLock { journal } ? AppHelper.journal : AppHelper.shared).link != nil else {
                    lock.withLock { current?.teardown = nil }
                    return
                }
                guard admitted else { throw HelperFailure(code: "closed", message: "The teardown barrier arrived after the helper finished its I/O.") }
                try await using { helper in
                    try await step("teardown", helper: helper, numbered: { _ in signal.yield(()) })
                    // A relaunched runtime's helper (`step`): its teardown's frames (the trees its stop and the fixtures'
                    // cleanup bring) come after the teardown there too, not during the test's last wait.
                    if lock.withLock({ journal }), let business = AppHelper.shared.link, business !== helper {
                        _ = try await business.call(Api.Commands.SystemStep.self, .init(name: "teardown"))
                    }
                }
            }
            current?.teardownQueued = ready
            current?.teardown = task
            return task
        }
    }

    /// Final case cleanup drains its runtime work while the case owner retains the helper until its barrier passed.
    static func retire<Value>(_ final: Bool = true, _ body: () throws -> Value) rethrows -> Value {
        guard final, !suppressed, lock.withLock({ owning }) else { return try body() }
        if finalizing { teardown() }
        else if !holding { return try body() }
        return try $retiring.withValue(true, operation: body)
    }
    nonisolated(nonsending) static func retire<Value>(_ final: Bool = true, _ body: () async throws -> Value) async rethrows -> Value {
        guard final, !suppressed, lock.withLock({ owning }) else { return try await body() }
        if finalizing {
            _ = await teardown().result
            do { try await continued("retire") } catch { fail(error) }
        } else if !holding { return try await body() }
        return try await $retiring.withValue(true, operation: body)
    }

    /// A repeated fixture keeps the link until all its cleanup defers finish, then ends that lifetime.
    nonisolated(nonsending) static func lifetime<Value>(_ final: Bool, _ body: () async throws -> Value) async rethrows -> Value {
        resume()
        do {
            let result = try await $finalizing.withValue(final) {
                try await $holding.withValue(true, operation: body)
            }
            if !final { await AppHelper.shared.stop(rotate: true) }
            return result
        } catch {
            if !final { await AppHelper.shared.stop(rotate: true) }
            throw error
        }
    }

    /// The case's end: what the app sent reaches its helper, which stops; a replay's helper exit is the verdict (it fails
    /// when the app did not do what the recording did), and so is each of its operations done at least as often as the
    /// recording did it (whichever helper start carried it; observations are asked as often as the app polls).
    static func finish() async throws {
        if controlled { await outbox.flush() }
        if let aborting = lock.withLock({ current?.aborting }) { await aborting.value }
        if !controlled { await settle() }
        await closeApplications()
        await settle()
        guard lock.withLock({ owning }) else { return }
        var recorder: Helper?
        if lock.withLock({ current?.applications == true }) {
            do {
                // Resolve the existing recorder lease and its source registration BEFORE counting starts. The final
                // metadata item holds this exact helper; it cannot create an uncounted lifetime while draining.
                recorder = try await using { $0 }
                await outbox.flush()
            } catch { fail(error) }
        }
        seal()
        if let recorder {
            for _ in 0... {
                await drain(final: false)
                let sealed = lock.withLock { () -> Bool in
                    guard pending == 0 else { return false }
                    closing = true
                    do {
                        let params = Api.SystemCallParams(kind: "replay.application.finish",
                            value: try encode(Finished(starts: UInt64(current?.start ?? 0))))
                        pending += 1
                        if !outbox.enqueue(params, helper: recorder, admitted: true) {
                            pending -= 1
                            if current?.failure == nil { current?.failure = HelperFailure(code: "capture", message: "The final application receipt exceeded its recorder budget.") }
                        }
                    } catch { if current?.failure == nil { current?.failure = error } }
                    return true
                }
                if sealed { break }
            }
        }
        await drain()
        await outbox.flush()
        let status = await AppHelper.shared.stop()
        let journalStatus = await AppHelper.journal.stop()
        await settle()
        for _ in 0... {
            let aborting = lock.withLock { () -> Task<Void, Never>? in
                if let aborting = current?.aborting { return aborting }
                precondition(borrowed == 0)
                current?.closed = true
                owning = false; journal = false; transfer = nil
                return nil
            }
            guard let aborting else { break }
            await aborting.value
            lock.withLock { current?.aborting = nil }
        }
        guard let at = lock.withLock({ current }) else { return }
        if let failure = at.failure { throw failure }
        if at.replaying, let status, status != 0 { throw HelperFailure(code: "replay", message: "The replaying helper failed (exit status \(status)).") }
        if at.replaying, let journalStatus, journalStatus != 0 { throw HelperFailure(code: "replay", message: "The replaying journal failed (exit status \(journalStatus)).") }
        if at.replaying, let missed = at.recorded.sorted(by: { $0.key.kind < $1.key.kind })
            .first(where: { !$0.key.kind.hasPrefix("observe.") && (at.asked[$0.key] ?? 0) < $0.value }) {
            throw HelperFailure(code: "replay", message: "The app did \(missed.key.kind) \(at.asked[missed.key] ?? 0) times, the recording \(missed.value).")
        }
    }

    /// A replay that went wrong: the case fails at its end with the first such error.
    static func fail(_ error: any Error, file: StaticString = #fileID, line: UInt = #line) {
        var first = false
        let source = lock.withLock { () -> String? in
            guard let at = current else { return nil }
            let previous = at.failure as? HelperFailure
            if at.failure == nil { current?.failure = error; first = true }
            if first, at.replaying, !at.closed {
                current?.applicationsClosed = true
                let helpers = at.sources.values.map(\.helper)
                current?.aborting = Task {
                    for helper in helpers { await helper.close() }
                    await closeApplications()
                }
            }
            guard at.replaying, let failure = error as? HelperFailure,
                  failure.code == "replay", previous != failure else { return nil }
            return at.folder.lastPathComponent
        }
        // Temporary: identify the first native failure's producer without error payloads or paths.
        if first {
            diagnostic("App first failure: \(String(describing: file).split(separator: "/").last ?? "unknown"):\(line) type=\(String(reflecting: type(of: error)).prefix(256))")
            for frame in Thread.callStackSymbols.prefix(12) {
                diagnostic(frame.split(separator: " ").map { $0.split(separator: "/").last.map(String.init) ?? "" }.joined(separator: " ").prefix(256))
            }
        }
        if let source, let failure = error as? HelperFailure {
            // The linked entry's close buffer is 1024 bytes; never render an arbitrary error payload here.
            let reason = String(decoding: failure.message.utf8.prefix(1024), as: UTF8.self)
            diagnostic("App replay failed (\(source)): \(reason)")
        }
    }

    /// One of the app's own I/O operations (`kind`, its `input`): recording sends its start, runs `live` and sends what came back;
    /// replaying asks the helper for the recorded answer (its place in that kind and input's stream) and runs nothing.
    /// Outside a case (and inside `live` work), live.
    nonisolated(nonsending) static func call<Input: Encodable, Value: Codable>(_ kind: String, _ input: Input, _ live: () async throws -> Value) async throws -> Value {
        let admitted = try request()
        defer { complete(admitted) }
        guard !suppressed, let at = lock.withLock({ current }) else { return try await live() }
        let requested = try encode(input)
        let (encoded, index) = try lock.withLock { () throws -> (Api.SystemValue, UInt64) in
            var encoded = requested
            var stream = Stream(kind: kind, input: requested.encoded())
            if at.replaying, at.recorded[stream] == nil, let original = at.sshProgressAliases[stream],
               let wire = Api.SystemValue.decode(original.input) {
                stream = original
                encoded = wire
            }
            let index = current?.asked[stream] ?? 0
            current?.asked[stream] = index + 1
            // The independent recorder cannot order another source's input by this action's link position.
            // Its real receipt frontier is the cross-source cause, sampled and queued under the same lock.
            if !at.replaying, at.applications, at.recorder != nil,
               !kind.hasPrefix("observe."), !kind.hasPrefix("replay."), !kind.hasPrefix("value.") {
                let action = Action(kind: kind, input: Data(encoded.encoded()), index: index, before: snapshot())
                let params = Api.SystemCallParams(kind: "replay.application.action", value: try encode(action))
                pending += 1
                if !outbox.enqueue(params, helper: nil, admitted: true) {
                    pending -= 1
                    throw HelperFailure(code: "capture", message: "The action frontier exceeded its recorder budget.")
                }
            }
            return (encoded, index)
        }
        if at.replaying {
            let answer = try await using { try await $0.call(Api.Commands.SystemCall.self, .init(kind: kind, at: index, value: encoded)) }
            if let failure = answer.error { throw try decode(Failure.self, failure).error }
            // Neither: the recording never did this (its stream has no such operation).
            guard let output = answer.result else { throw HelperFailure(code: "unrecorded", message: "The recording never did \(kind).") }
            return try decode(Value.self, output)
        }
        // Its start goes first, and the helper has it before the operation runs: what the operation causes (another
        // process's effect the helper sees) is recorded after it, as upstream's journal kept the open row before the read.
        // A round trip while recording only; replaying waits for nothing.
        if at.applications, at.recorder != nil,
           !kind.hasPrefix("observe."), !kind.hasPrefix("replay."), !kind.hasPrefix("value.") { await outbox.flush() }
        let operation = operations.withLock { $0 += 1; return $0 }
        do { _ = try await using { try await $0.call(Api.Commands.SystemCall.self, .init(kind: kind, value: encoded, operation: operation)) } }
        catch { fail(error) }
        // What it does inside (another System operation it calls) is part of it: recorded once, as this operation.
        let result: Result<Value, any Error>
        do { result = .success(try await $suppressed.withValue(true) { try await live() }) } catch { result = .failure(error) }
        switch result {
        case .success(let output): outbox.send(.init(kind: kind, value: encoded, result: try encode(output), operation: operation))
        case .failure(let error): outbox.send(.init(kind: kind, value: encoded, error: try encode(Failure(error)), operation: operation))
        }
        return try result.get()
    }
    /// The case's System operations, numbered as recorded (a start and its outcome carry the same number).
    private static let operations = OSAllocatedUnfairLock(initialState: UInt64(0))

    /// A value the app makes and reads at once (`value.<kind>`, of `input`): recording makes it live and sends it;
    /// replaying takes the recorded one, in order per kind and input (past the recording's: a fresh one).
    static func made<Value: Codable>(kind: String, input: some Encodable = Nothing(), _ live: () -> Value) -> Value {
        guard !suppressed, let at = lock.withLock({ current }), !at.closed, let input = try? encode(input) else { return live() }
        let stream = Stream(kind: "value." + kind, input: input.encoded())
        if at.replaying {
            if Value.self == Date.self {
                if let date = lock.withLock({ current?.clock?.read() }) as? Value { return date }
                // The recording read no date at all (a case recorded before this read was made): this case is not the
                // recorded one. It fails at its end, as any replay divergence; the cases after it still run.
                fail(HelperFailure(code: "replay", message: "A replay date has no recorded clock observation: the recording made no date (read by \(kind))."))
                return live()
            }
            let next = lock.withLock { () -> [UInt8]? in
                let key = current?.values[stream] == nil ? (current?.sshProgressAliases[stream] ?? stream) : stream
                return current?.values[key]?.isEmpty == false ? current?.values[key]?.removeFirst() : nil
            }
            if let next, let value = try? decode(Value.self, next) { return value }
            return live()
        }
        let admitted = try! request()
        defer { complete(admitted) }
        let value = $suppressed.withValue(true) { live() }
        if let encoded = try? encode(value) { outbox.send(.init(kind: stream.kind, value: input, result: encoded)) }
        return value
    }

    /// An id the app makes at `site` (its file, function and what it is for): from the case's seed, the site and how many
    /// it made there, so a replay makes the same ones (a site making more or fewer shifts only its own later ids). Nil
    /// outside a case or inside `live` work.
    static func made(_ site: String) -> UUID? {
        guard !suppressed else { return nil }
        let picked = lock.withLock { () -> (UUID, UInt64)? in
            guard current != nil else { return nil }
            current!.counts[site, default: 0] += 1
            return (current!.seed, current!.counts[site]!)
        }
        guard let (seed, count) = picked else { return nil }
        let bytes = withUnsafeBytes(of: seed.uuid) { Array($0) } + Array(site.utf8) + withUnsafeBytes(of: count.littleEndian) { Array($0) }
        // FNV-1a from two bases, each mixed (SplitMix64's finalizer): 128 stable bits.
        func half(_ basis: UInt64) -> UInt64 {
            var z = bytes.reduce(basis) { ($0 ^ UInt64($1)) &* 0x100000001b3 }
            z = (z ^ (z >> 30)) &* 0xbf58476d1ce4e5b9; z = (z ^ (z >> 27)) &* 0x94d049bb133111eb
            return z ^ (z >> 31)
        }
        var value = (half(0xcbf29ce484222325).bigEndian, half(0x6c62272e07bb0142).bigEndian)
        return withUnsafeMutableBytes(of: &value) { raw in
            raw[6] = raw[6] & 0x0f | 0x40; raw[8] = raw[8] & 0x3f | 0x80
            return UUID(uuid: raw.load(as: uuid_t.self))
        }
    }

    /// An identity another program made (`kind`, live `value`) as the recording knew it: the same live value maps to
    /// the same recorded one.
    static func identity(kind: String, value: UUID) -> UUID {
        if let bound = lock.withLock({ current?.identities[kind]?[value] }) { return bound }
        let recorded = UUID(uuidString: made(kind: "identity." + kind) { value.uuidString }) ?? value
        lock.withLock { current?.identities[kind, default: [:]][value] = recorded }
        return recorded
    }

    /// Work a test does live on purpose, also in replay (real shells running the app's wrappers): nothing in it is
    /// recorded or replayed.
    static func live<Value>(_ body: () throws -> Value) rethrows -> Value { try $suppressed.withValue(true) { try body() } }
    nonisolated(nonsending) static func live<Value>(_ body: () async throws -> Value) async rethrows -> Value { try await $suppressed.withValue(true) { try await body() } }

    /// What the app sends while recording, in the order it made it, on the running helper (one started for it when
    /// none runs). Its order is the link's: per kind the order it was made.
    private static let outbox = Outbox()
    private final class Outbox: @unchecked Sendable {
        /// A lifetime's journal row (`Ticket`): its open, what the app did on it, what its world gave it.
        enum Row: Sendable { case open(Api.SystemOpenParams), output(Api.SystemEventParams), input(Api.SystemEventParams) }
        private enum Item { case call(Api.SystemCallParams, Bool), row(Row, Bool), metadata(Api.SystemCallParams, Helper?, Bool, Int), turn(Api.SystemCallParams, Helper?, UInt64, Bool, Int), flush(CheckedContinuation<Void, Never>) }
        private let items: AsyncStream<Item>.Continuation
        private struct Queue {
            var bytes = 0
            var pending = 0
            var waiters: [CheckedContinuation<Void, Never>] = []
        }
        private let queued = OSAllocatedUnfairLock(initialState: Queue())
        // Native callbacks cannot wait for the recorder. Bound queued metadata to one MiB; exceeding the budget
        // fails the capture, while the real callback still runs unchanged.
        private let budget = 1 << 20
        init() {
            let (stream, items) = AsyncStream<Item>.makeStream()
            self.items = items
            Task.detached {
                for await item in stream {
                    switch item {
                    case .flush(let done):
                        // No later queued row is posted until this flush's earlier receipts are complete.
                        await withCheckedContinuation { ready in
                            self.queued.withLock { state in
                                if state.pending == 0 { ready.resume() }
                                else { state.waiters.append(ready) }
                            }
                        }
                        done.resume()
                    case .metadata(let params, let helper, let admitted, let size), .turn(let params, let helper, _, let admitted, let size):
                        let epoch:UInt64? = { if case .turn(_,_,let epoch,_,_)=item{return epoch};return nil }()
                        self.queued.withLock { $0.pending += 1 }
                        let completed: @Sendable (Result<Void, Error>) -> Void = { result in
                            if case .failure(let error) = result, epoch == nil || AppReplay.lock.withLock({AppReplay.current?.epoch==epoch && AppReplay.current?.closed==false}) { AppReplay.fail(error) }
                            let ready = self.queued.withLock { state -> [CheckedContinuation<Void, Never>] in
                                state.bytes -= size; state.pending -= 1
                                guard state.pending == 0 else { return [] }
                                defer { state.waiters = [] }
                                return state.waiters
                            }
                            AppReplay.complete(admitted)
                            ready.forEach { $0.resume() }
                        }
                        if let epoch {
                            await MainActor.run {}
                            guard let helper,AppReplay.lock.withLock({AppReplay.current?.epoch==epoch && AppReplay.current?.closed==false && AppReplay.current?.applicationsClosed==false && !AppReplay.closing && !AppReplay.halted && AppReplay.current?.sources[ObjectIdentifier(helper.source)]?.helper === helper}),helper.source.running else {
                                completed(.failure(LinkError.lost));continue
                            }
                        }
                        do {
                            let post: @Sendable (Helper) async -> Bool = { helper in
                                await helper.post(Api.Commands.SystemCall.self, params,
                                    numbered: { helper.source.exclude(route: 0, call: $0) }, completed: completed)
                            }
                            let sent: Bool
                            if let helper { sent = await post(helper) }
                            else { sent = try await AppReplay.using(post) }
                            if !sent { completed(.failure(LinkError.lost)) }
                        } catch { completed(.failure(error)) }
                    case .row(let row, let admitted):
                        defer { AppReplay.complete(admitted) }
                        do {
                            let sent = try await AppReplay.using { helper -> Bool in
                                switch row {
                                case .open(let params): return await helper.post(Api.Commands.SystemOpen.self, params)
                                case .output(let params): return await helper.post(Api.Commands.SystemOutput.self, params)
                                case .input(let params): return await helper.post(Api.Commands.SystemInput.self, params)
                                }
                            }
                            guard sent else { throw HelperFailure(code: "closed", message: "The helper closed before a journal row was sent.") }
                        } catch { AppReplay.fail(error) }
                    case .call(let params, let admitted):
                        await Self.deliver(params, admitted: admitted)
                    }
                }
            }
        }
        /// The app's I/O (an operation's outcome, a value it made) is recorded once a helper answered it. An operation can
        /// end the helper it went to (a test ending its helper): what that link lost goes on the next helper the app runs,
        /// where the replay finds an outcome by its operation (replay-peer `adopt`). With none running when the case
        /// drains (the test kept it ended), a helper starts for it then, the test's own work done.
        private static func deliver(_ params: Api.SystemCallParams, admitted: Bool, after lost: Helper? = nil) async {
            do {
                // As the app's I/O goes (`using`: its recorder, else its running helper); after a lost link, the next one.
                var helper: Helper? = lost
                if lost == nil { helper = try await AppReplay.using { $0 } }
                while helper === lost {
                    let independent = AppReplay.lock.withLock { AppReplay.current?.recorder != nil }
                    if !independent, let next = AppHelper.shared.link, next !== lost { helper = next; break }
                    if independent || AppReplay.lock.withLock({ !AppReplay.waiters.isEmpty }) { helper = try await AppReplay.using { $0 } }
                    if helper === lost { try await Task.sleep(for: .milliseconds(10)) }
                }
                guard let helper else { AppReplay.complete(admitted); return }
                let again: @Sendable () -> Void = { Task.detached { await deliver(params, admitted: admitted, after: helper) } }
                let sent = await helper.post(Api.Commands.SystemCall.self, params, completed: { result in
                    switch result {
                    case .success: AppReplay.complete(admitted)
                    case .failure(let error as LinkError) where error == .lost: again()
                    case .failure(let error): AppReplay.fail(error); AppReplay.complete(admitted)
                    }
                })
                if !sent { again() }
            } catch { AppReplay.fail(error); AppReplay.complete(admitted) }
        }
        func enqueue(_ params: Api.SystemCallParams, helper: Helper?, admitted: Bool, turn:UInt64? = nil) -> Bool {
            let size = Api.Command.system(.call(params)).encoded().count
            guard queued.withLock({ used in
                guard size <= budget - used.bytes else { return false }
                used.bytes += size
                return true
            }) else { return false }
            if let turn { items.yield(.turn(params,helper,turn,admitted,size)) }
            else { items.yield(.metadata(params, helper, admitted, size)) }
            return true
        }
        func metadata(_ params: Api.SystemCallParams, helper: Helper? = nil) {
            do {
                let admitted = try AppReplay.request()
                if !enqueue(params, helper: helper, admitted: admitted) {
                    AppReplay.complete(admitted)
                    AppReplay.fail(HelperFailure(code: "capture", message: "The application recorder exceeded its queued metadata budget."))
                }
            } catch { AppReplay.fail(error) }
        }
        func send(_ params: Api.SystemCallParams) {
            guard let admitted = AppReplay.admit() else { return }
            items.yield(.call(params, admitted))
        }
        func row(_ row: Row) {
            guard let admitted = AppReplay.admit() else { return }
            items.yield(.row(row, admitted))
        }
        func flush() async { await withCheckedContinuation { items.yield(.flush($0)) } }
    }
}

extension AppReplay {
    /// One row of a lifetime: its kind as the journal names it (`in.output`, `out.input`, ...) and its value (`value`).
    struct Event: Sendable { let kind: String; let value: [UInt8] }

    /// A row's value: the app's binary value (SystemValue) of `item`, bytes as bytes.
    static func value(_ item: some Encodable) throws -> [UInt8] { try encode(item).encoded() }
    /// The bytes a row carries (a pty's output); none when it holds no bytes.
    static func bytes(_ value: [UInt8]) -> Data { (try? decode(Data.self, value)) ?? Data() }

    /// A lifetime of the app's world it runs itself (a terminal process), as upstream's journal ticket (its open,
    /// `action`: what the app did on it, `emit`: what its world gave it). Its rows are protocol rows to the helper (spec
    /// "Protocol": the app never writes captures; the helper's link recording keeps them): system.open, system.output,
    /// system.input. Replaying, nothing runs: the helper's replay gives each recorded `in.` row as a system.row, in the
    /// lifetime's own order, the next once the app took the one before it (its echo, a system.input); lifetimes are
    /// independent streams (spec "Mosh").
    final class Ticket: @unchecked Sendable {
        let id: UInt64
        let replaying: Bool
        private let lock = NSLock()
        private var refused = false, delivering = false
        private var receive: ((Event) -> Void)?
        private var consumer: DispatchQueue?
        private var waits: ((Event, AnySequence<Event>) -> String?)?
        private var held: [Event] = []
        fileprivate init(_ id: UInt64, replaying: Bool) { (self.id, self.replaying) = (id, replaying) }
        /// Replay: a creation the recording never saw begin (the replay said `unrecorded`); nothing arrives on it.
        var unseen: Bool { lock.withLock { refused } }
        func action(kind: String, value: [UInt8] = []) throws {
            AppReplay.outbox.row(.output(.init(ticket: id, kind: "out." + kind, value: value)))
        }
        /// Capture: what the lifetime's world gave the app (replay gives it back; nothing to send then).
        func emit(kind: String, value: [UInt8] = []) throws {
            guard !replaying else { return }
            AppReplay.outbox.row(.input(.init(ticket: id, kind: "in." + kind, value: value)))
        }
        /// Replay: an input recorded after the app changed its own state waits, with the lifetime's later records, while
        /// `waits` names what it waits for (given its later records here); `recheck` once that state changed.
        func gate(_ waits: @escaping (Event, AnySequence<Event>) -> String?) { lock.withLock { self.waits = waits }; recheck() }
        func recheck() { deliver() }
        /// The queue its consumer handles what arrives on: a row is taken (echoed) once that queue ran what it was given.
        func through(_ queue: DispatchQueue) { lock.withLock { consumer = queue } }
        /// Replay: `receive` gets each row as it arrives. `failed` is for a lifetime the replay refuses; one the recording
        /// never saw begin (`unseen`) just gets nothing, as upstream's terminal processes.
        func listen(_ receive: @escaping (Event) -> Void, failed: @escaping (any Error) -> Void) throws {
            lock.withLock { self.receive = receive }
            deliver()
        }
        fileprivate func arrived(_ event: Event) {
            if event.kind == "unrecorded" { lock.withLock { refused = true }; return }
            lock.withLock { held.append(event) }
            deliver()
        }
        /// The held rows the gate lets through, in order, one deliverer at a time.
        private func deliver() {
            for _ in 0... {
                let next = lock.withLock { () -> (Event, (Event) -> Void, DispatchQueue?)? in
                    guard !delivering, let receive, let first = held.first else { return nil }
                    if let waits, waits(first, AnySequence(held.dropFirst())) != nil { return nil }
                    held.removeFirst(); delivering = true
                    return (first, receive, consumer)
                }
                guard let (event, receive, consumer) = next else { return }
                receive(event)
                let echo: @Sendable () -> Void = { AppReplay.outbox.row(.input(.init(ticket: self.id, kind: event.kind, value: event.value))) }
                if let consumer { consumer.async(execute: echo) } else { echo() }
                lock.withLock { delivering = false }
            }
        }
    }

    /// A lifetime the app begins (`open.<kind>` of `input`, a value): its ticket; none outside a case (or inside `live`
    /// work), where it runs as it does.
    static func open(kind: String, input: [UInt8]) throws -> Ticket? {
        guard !suppressed else { return nil }
        let ticket = lock.withLock { () -> Ticket? in
            guard let at = current else { return nil }
            current!.ticket += 1
            let ticket = Ticket(current!.ticket, replaying: at.replaying)
            current!.tickets[ticket.id] = ticket
            return ticket
        }
        guard let ticket else { return nil }
        _ = rows
        outbox.row(.open(.init(ticket: ticket.id, kind: "open." + kind, input: input, poll: false)))
        return ticket
    }

    /// The rows a replay gives (system.row, a part's notification about no object): to their lifetimes.
    private static let rows: UUID = AppHelper.objects.listen(part: Api.Commands.SystemOpen.part) { notify, _ in
        guard case .system(.row(let row)) = notify else { return }
        lock.withLock { current?.tickets[row.ticket] }?.arrived(Event(kind: row.kind, value: row.value))
    }
}
#else
/// Release stub: capture and replay exist only in Debug/benchmark builds; production calls pass through
/// with the minimal stop/seal lifecycle gate that prevents late helper restarts during shutdown.
enum AppReplay {
    private struct State: Sendable { var halted = false, terminal = false }
    private static let state = OSAllocatedUnfairLock(initialState: State())

    struct Nothing: Encodable, Equatable, Sendable {}
    struct Scope: Hashable, Sendable {
        let consumer: String
        let epoch: UInt64, route: UInt64, object: UInt64
    }
    struct Application: Hashable, Sendable {}
    struct Received<Value: Sendable>: Sendable {
        let value: Value
        let application: Application?
        var coalesced: [Application] = []
        init(_ value: Value, application: Application?) { self.value = value; self.application = application }
        init(_ value: Value, consumer: String) { self.value = value; self.application = nil }
    }
    struct Batch: Sendable {
        let inputs: [Application]
        let coalesced: [Application]
    }

    @TaskLocal static var object: AppHelper.Objects.Key?
    @TaskLocal static var retiring = false
    @TaskLocal static var fixture = false

    static var epoch: UInt64? { nil }
    static var replaying: Bool { false }
    static var controlled: Bool { false }
    static var replayed: Bool { false }
    static var capture: String? { nil }
    static var closed: Bool { false }
    static var stopped: Bool {
        get { state.withLock { $0.halted } }
        set { state.withLock { $0.halted = newValue } }
    }

    static func start() -> (case: URL, index: Int)? { nil }
    static func started(_ helper: Helper, replay index: Int? = nil, epoch: UInt64, recorder: Bool = false) async {}
    static func fail(_ error: any Error, file: StaticString = #fileID, line: UInt = #line) {}
    static func resume() { state.withLock { if !$0.terminal { $0.halted = false } } }
    static func seal() { state.withLock { $0.terminal = true } }
    static func beginStop() {}
    static func endStop(rotate: Bool) { state.withLock { if rotate && !$0.terminal { $0.halted = false } } }
    static func rotate() { state.withLock { if !$0.terminal { $0.halted = false } } }
    static func flush() async {}
    static func relinquish() async {}
    static func handoff(after backend: Task<Int32?, Never>) {}
    static func transferred() async {}
    static func request() throws -> Bool { true }
    static func admit() -> Bool? { true }
    static func complete(_ admitted: Bool) {}

    @discardableResult
    static func receive(_ body: @escaping @Sendable () async -> Void) -> Task<Void, Never> {
        Task { await body() }
    }

    static func numbered(_ helper: Helper, route: UInt64, name: String,
                         then numbered: @escaping @Sendable (UInt64) -> Void) -> @Sendable (UInt64) -> Void {
        numbered
    }

    static func observe<Value>(_ batch: Batch, _ body: () throws -> Value) rethrows -> Value { try body() }

    static func apply(_ scope: Scope, receipt: Helper.Receipt? = nil,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      _ body: @escaping @Sendable () -> Void) {
        body()
    }
    static func apply(_ batch: Batch,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      completed: @escaping @Sendable (Bool) -> Void = { _ in },
                      _ body: @escaping @Sendable () -> Void) {
        body()
        completed(true)
    }
    static func apply(_ batch: Batch,
                      enqueue: @escaping @Sendable (@escaping @Sendable () -> Void) -> Void = { $0() },
                      completed: @escaping @Sendable (Bool) -> Void = { _ in },
                      local: UInt64? = nil,
                      prepare: @escaping @Sendable () -> (@Sendable () -> Void)) {
        let body = prepare()
        body()
        completed(true)
    }

    nonisolated(nonsending) static func call<Input: Encodable, Value: Codable>(
        _ kind: String, _ input: Input, _ live: () async throws -> Value
    ) async throws -> Value {
        try await live()
    }

    static func made<Value: Codable>(kind: String, input: some Encodable = Nothing(), _ live: () -> Value) -> Value {
        live()
    }
    static func made(_ site: String) -> UUID? { nil }
    static func identity(kind: String, value: UUID) -> UUID { value }
}
#endif
