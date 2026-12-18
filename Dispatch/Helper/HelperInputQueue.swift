import Foundation

/// One attached terminal's outgoing ordered calls (`PaneBackend`), in the order they were queued:
/// a call goes on the wire as soon as the one before it is on the wire (the link owns its credit, and
/// a call controls when it is safe to start the next one). Before each call the queue passes `gate`;
/// `false` drops the call it was for.
@MainActor
final class HelperInputQueue<Keys> {
  /// Awaits a call's reply once `ordered` put it on the wire.
  typealias Reply = @MainActor () async -> Void

  private let gate: @MainActor () async -> Bool
  /// Puts one call on the wire (waits for that, not for its reply); nil when it was not sent.
  private let send: @MainActor (Keys) async -> Reply?
  private let idle: @MainActor () -> Void
  private var items: [Keys] = []
  /// Calls on the wire whose replies have not come, oldest first.
  private var outstanding: [(id: Int, reply: Task<Void, Never>)] = []
  private var calls = 0
  var sending: Task<Void, Never>? { running ? tail : nil }
  var replies: [Task<Void, Never>] { outstanding.map(\.reply) }
  var tasks: [Task<Void, Never>] { [sending].compactMap { $0 } + replies }
  /// The worker (running or finished): a new one starts after it, so calls never overtake.
  private var tail: Task<Void, Never>?
  private var running = false
  private var generation = 0

  /// Typed calls carry their own request parameters. The link owns its credit, and a call controls when it
  /// is safe to start the next one (on numbering, or on reply for open/other barriers).
  init(gate: @escaping @MainActor () async -> Bool, idle: @escaping @MainActor () -> Void = {},
       ordered: @escaping @MainActor (Keys) async -> Reply?) {
    self.gate = gate
    self.send = ordered
    self.idle = idle
  }

  /// Calls appended from now on go out after what `previous` (the queue an earlier attachment of the same tab used)
  /// already took on.
  @discardableResult func follow(_ previous: HelperInputQueue?) -> Task<Void, Never>? {
    guard let previous, previous !== self, let theirs = previous.tail else { return nil }
    let mine = tail
    tail = Task {
      await theirs.value
      await mine?.value
    }
    return tail
  }

  /// Calls waiting to go out (tests).
  var queued: Int { items.count }
  /// Calls on the wire whose replies have not come (tests).
  var unanswered: Int { outstanding.count }

  func append(ordered work: Keys) {
    items.append(work)
    guard !running else { return }
    running = true
    generation += 1
    let generation = generation, previous = tail
    tail = Task {
      await previous?.value
      await run(generation)
    }
  }

  /// Drops what has not gone out and stops the worker; calls already on the wire keep their replies. Input appended
  /// later starts again, after the stopped worker returned.
  func cancel() {
    items.removeAll()
    tail?.cancel()
    running = false
    generation += 1
    if outstanding.isEmpty { idle() }
  }

  private func run(_ generation: Int) async {
    while self.generation == generation, !Task.isCancelled, !items.isEmpty {
      let passed = await gate()
      guard self.generation == generation, !Task.isCancelled, !items.isEmpty else { break }
      let item = items.removeFirst()
      guard passed, let reply = await send(item) else { continue }
      calls += 1
      let id = calls
      outstanding.append((id, Task {
        await reply()
        outstanding.removeAll { $0.id == id }
        if !running, outstanding.isEmpty { idle() }
      }))
    }
    if self.generation == generation {
      running = false
      if outstanding.isEmpty { idle() }
    }
  }
}
