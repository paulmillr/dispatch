import Foundation
import os

/// One attached terminal's outgoing ordered calls (`PaneBackend` on Mac, `MobilePaneFeed` on iOS), in the order they
/// were queued: a call goes on the wire as soon as the one before it is on the wire (the link owns its credit, and
/// a call controls when it is safe to start the next one). Before each call the queue passes `gate`; `false` drops the
/// call it was for.
final class HelperInputQueue<Keys: Sendable>: Sendable {
  /// Awaits a `@MainActor` call's reply once `ordered` put it on the wire.
  typealias Reply = @MainActor () async -> Void
  /// Awaits a nonisolated call's reply once `ordered` put it on the wire.
  typealias SendableReply = @Sendable () async -> Void

  private struct State: Sendable {
    var items: [Keys] = []
    /// Calls on the wire whose replies have not come, oldest first.
    var outstanding: [(id: Int, reply: Task<Void, Never>)] = []
    var calls = 0
    /// The worker (running or finished): a new one starts after it, so calls never overtake.
    var tail: Task<Void, Never>?
    var running = false
    /// Calls currently inside `send(item)` before going on the wire (kept visible to `tasks`/`sending` across `cancel()`).
    var dispatching = 0
    var generation = 0
  }

  private let gate: @Sendable () async -> Bool
  /// Puts one call on the wire (waits for that, not for its reply); nil when it was not sent.
  private let send: @Sendable (Keys) async -> SendableReply?
  private let idle: @Sendable () -> Void
  private let state = OSAllocatedUnfairLock(initialState: State())

  var sending: Task<Void, Never>? { state.withLock { ($0.running || $0.dispatching > 0) ? $0.tail : nil } }
  var replies: [Task<Void, Never>] { state.withLock { $0.outstanding.map(\.reply) } }
  var tasks: [Task<Void, Never>] {
    state.withLock { (($0.running || $0.dispatching > 0) ? [$0.tail].compactMap { $0 } : []) + $0.outstanding.map(\.reply) }
  }

  /// Nonisolated `Sendable` queue (used by `MobilePaneFeed`): items run strictly in order without hopping to
  /// `@MainActor`.
  init(ordered: @escaping @Sendable (Keys) async -> SendableReply?) {
    self.gate = { true }
    self.send = ordered
    self.idle = {}
  }

  /// Typed calls carry their own request parameters. The link owns its credit, and a call controls when it
  /// is safe to start the next one (on numbering, or on reply for open/other barriers).
  @MainActor
  init(gate: @escaping @MainActor () async -> Bool, idle: @escaping @MainActor () -> Void = {},
       ordered: @escaping @MainActor (Keys) async -> Reply?) {
    self.gate = { await gate() }
    self.send = { item in
      guard let reply = await ordered(item) else { return nil }
      return { await reply() }
    }
    // Always on a later main-actor turn, never inside the caller's (a `cancel()` on the main thread): the Mac's idle
    // retires the pane's flight (Pane.flight), which `Pane.flush`/`drain` read before a route closes. Run at once, it
    // retired the flight in the middle of the close that cancelled it and changed the order of the closes after it.
    self.idle = { Task { @MainActor in idle() } }
  }

  /// Runs `work`, suspending until it calls `out` (or returns), and returns a reply closure awaiting its completion.
  /// Uncancellable once started so a cancelled worker still finishes putting an in-flight call or barrier on the wire
  /// before any successor begins.
  static func untilSent(_ work: @escaping @Sendable (_ out: @escaping @Sendable () -> Void) async -> Void) async -> SendableReply {
    let (out, went) = AsyncStream<Void>.makeStream()
    let sent = Task { for await _ in out {} }
    let reply = Task {
      defer { went.finish() }
      await work { went.finish() }
    }
    await sent.value
    return { await reply.value }
  }

  /// Calls appended from now on go out after what `previous` (the queue an earlier attachment of the same tab used)
  /// already took on.
  @discardableResult func follow(_ previous: HelperInputQueue?) -> Task<Void, Never>? {
    guard let previous, previous !== self, let theirs = previous.state.withLock({ $0.tail }) else { return nil }
    return state.withLock { state in
      let mine = state.tail
      let joined = Task {
        await theirs.value
        await mine?.value
      }
      state.tail = joined
      return joined
    }
  }

  /// Calls waiting to go out (tests).
  var queued: Int { state.withLock { $0.items.count } }
  /// Calls on the wire whose replies have not come (tests).
  var unanswered: Int { state.withLock { $0.outstanding.count } }

  func append(ordered work: Keys) {
    state.withLock { state in
      state.items.append(work)
      guard !state.running else { return }
      state.running = true
      state.generation += 1
      let generation = state.generation, previous = state.tail
      state.tail = Task {
        await previous?.value
        await self.run(generation)
      }
    }
  }

  /// Drops what has not gone out and stops the worker; calls already on the wire keep their replies. Input appended
  /// later starts again, after the stopped worker returned.
  func cancel() {
    let becameIdle = state.withLock { state -> Bool in
      state.items.removeAll()
      state.tail?.cancel()
      state.running = false
      state.generation += 1
      return state.dispatching == 0 && state.outstanding.isEmpty
    }
    if becameIdle { idle() }
  }

  private func run(_ generation: Int) async {
    while true {
      let step: (continueWork: Bool, becameIdle: Bool) = state.withLock { state in
        guard state.generation == generation else { return (false, false) }
        guard !Task.isCancelled, !state.items.isEmpty else {
          state.running = false
          return (false, state.dispatching == 0 && state.outstanding.isEmpty)
        }
        return (true, false)
      }
      guard step.continueWork else {
        if step.becameIdle { idle() }
        return
      }
      let passed = await gate()
      let next: (item: Keys?, dropped: Bool, becameIdle: Bool) = state.withLock { state in
        guard state.generation == generation else { return (nil, false, false) }
        guard !Task.isCancelled, !state.items.isEmpty else {
          state.running = false
          return (nil, false, state.dispatching == 0 && state.outstanding.isEmpty)
        }
        let item = state.items.removeFirst()
        guard passed else { return (nil, true, false) }
        state.dispatching += 1
        return (item, false, false)
      }
      if next.dropped { continue }
      guard let item = next.item else {
        if next.becameIdle { idle() }
        return
      }
      let reply = await send(item)
      let becameIdle = state.withLock { state -> Bool in
        state.dispatching -= 1
        guard let reply else {
          return !state.running && state.dispatching == 0 && state.outstanding.isEmpty
        }
        state.calls += 1
        let id = state.calls
        let task = Task {
          await reply()
          let becameIdle = self.state.withLock { state -> Bool in
            state.outstanding.removeAll { $0.id == id }
            return !state.running && state.dispatching == 0 && state.outstanding.isEmpty
          }
          if becameIdle { self.idle() }
        }
        state.outstanding.append((id, task))
        return false
      }
      if becameIdle { idle() }
    }
  }
}
