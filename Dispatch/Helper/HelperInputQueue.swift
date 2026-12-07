import Foundation

/// One attached terminal's outgoing input (`PaneBackend`), in the order it was typed, without waiting
/// for each call's reply: a key goes on the wire as soon as the one before it is on the wire (the connection's transport
/// queue is serial, so the helper reads them in that order), as plain ssh streams keystrokes. Waiting for every reply
/// cost one round trip per key: ten keys took 12.6 s over a 1 s link.
///
/// Before each call the queue passes `gate` (the attach confirmation, a control client still on the PTY, whether the
/// tab still shows the terminal); `false` drops the call it was for. Input queued meanwhile joins into one call, and
/// so does input typed while the calls on the wire already hold `budget` bytes (the helper lends each subscription
/// 1 MiB of input credit and takes it back as each call completes) or number `depth`. Checked keys (`terminals.keys`,
/// possibly through another endpoint's connection) never join: they wait until every earlier call was answered, and
/// later input waits for their answer. Nothing is retried; `send` reports its own failures.
@MainActor
final class HelperInputQueue<Keys> {
  enum Item {
    case input(Data)
    case keys(Data, Keys)

    var count: Int {
      switch self {
      case .input(let bytes), .keys(let bytes, _): bytes.count
      }
    }
  }

  private enum Submission {
    case input(Item)
    case ordered(Keys)

    var count: Int {
      if case .input(let item) = self { return item.count }
      return 0
    }
  }

  /// Awaits a call's reply once `send` put it on the wire.
  typealias Reply = @MainActor () async -> Void

  nonisolated static var budget: Int { 256 * 1024 }
  nonisolated static var depth: Int { 64 }

  private let gate: @MainActor () async -> Bool
  /// Puts one call on the wire (waits for that, not for its reply); nil when it was not sent.
  private let send: @MainActor (Submission) async -> Reply?
  private let idle: @MainActor () -> Void
  private let budget: Int
  private let depth: Int
  private var items: [Submission] = []
  /// Calls on the wire whose replies have not come, oldest first, with their sizes.
  private var outstanding: [(id: Int, count: Int, reply: Task<Void, Never>)] = []
  private var calls = 0
  var sending: Task<Void, Never>? { running ? tail : nil }
  var replies: [Task<Void, Never>] { outstanding.map(\.reply) }
  var tasks: [Task<Void, Never>] { [sending].compactMap { $0 } + replies }
  /// The worker (running or finished): a new one starts after it, so calls never overtake.
  private var tail: Task<Void, Never>?
  private var running = false
  private var generation = 0

  init(budget: Int = HelperInputQueue.budget, depth: Int = HelperInputQueue.depth,
       gate: @escaping @MainActor () async -> Bool, send: @escaping @MainActor (Item) async -> Reply?) {
    self.gate = gate
    self.send = { if case .input(let item) = $0 { return await send(item) }; return nil }
    self.budget = max(1, budget)
    self.depth = max(1, depth)
    self.idle = {}
  }

  /// Typed calls carry their own request parameters. The link owns its credit, and a call controls when it
  /// is safe to start the next one (on numbering, or on reply for open/other barriers).
  init(gate: @escaping @MainActor () async -> Bool, idle: @escaping @MainActor () -> Void,
       ordered: @escaping @MainActor (Keys) async -> Reply?) {
    self.gate = gate
    self.send = { if case .ordered(let work) = $0 { return await ordered(work) }; return nil }
    self.budget = Self.budget
    self.depth = Self.depth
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

  func append(_ item: Item) { append(.input(item)) }
  func append(ordered work: Keys) { append(.ordered(work)) }

  private func append(_ item: Submission) {
    items.append(item)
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
    while self.generation == generation, !Task.isCancelled, let first = items.first {
      if case .input(.keys) = first {
        // Earlier calls may have gone through another connection: none may still be on its way.
        while let oldest = outstanding.first { await oldest.reply.value }
      } else if case .input = first {
        // Room on the wire for at least the first chunk (a chunk larger than the budget goes alone).
        while let oldest = outstanding.first, outstanding.count >= depth || used + first.count > budget {
          await oldest.reply.value
        }
      }
      let passed = await gate()
      guard self.generation == generation, !Task.isCancelled else { break }
      guard let item = take(limit: max(budget - used, items.first?.count ?? 0)) else { break }
      guard passed, let reply = await send(item) else { continue }
      if case .input(.keys) = item {
        await reply()
      } else {
        calls += 1
        let id = calls
        outstanding.append((id, item.count, Task {
          await reply()
          outstanding.removeAll { $0.id == id }
          if !running, outstanding.isEmpty { idle() }
        }))
      }
    }
    if self.generation == generation {
      running = false
      if outstanding.isEmpty { idle() }
    }
  }

  private var used: Int { outstanding.reduce(0) { $0 + $1.count } }

  /// The next call: queued plain input joins up to `limit` bytes; keys go alone.
  private func take(limit: Int) -> Submission? {
    guard !items.isEmpty else { return nil }
    let first = items.removeFirst()
    guard case .input(.input(var bytes)) = first else { return first }
    while case .input(.input(let more))? = items.first, bytes.count + more.count <= limit {
      bytes.append(more)
      items.removeFirst()
    }
    return .input(.input(bytes))
  }
}
