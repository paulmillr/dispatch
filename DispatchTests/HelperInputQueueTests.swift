import XCTest
@testable import DispatchApp

/// The per-tab input queue and scroll joining of `HelperWorkspace`, without a helper: a fake wire records what goes
/// out and answers when the test says so.
@MainActor
final class HelperInputQueueTests: XCTestCase {
  private typealias Queue = HelperInputQueue<String>

  /// Records calls in the order they went on the wire; each reply comes when the test answers it.
  @MainActor
  private final class Wire {
    var sent: [String] = []
    private var replies: [AsyncStream<Void>.Continuation] = []

    func send(_ item: Queue.Item) async -> Queue.Reply? {
      switch item {
      case .input(let bytes): sent.append(String(decoding: bytes, as: UTF8.self))
      case .keys(let bytes, let binding): sent.append(binding + ":" + String(decoding: bytes, as: UTF8.self))
      }
      let (answered, answer) = AsyncStream<Void>.makeStream()
      replies.append(answer)
      return { for await _ in answered {} }
    }

    func answer(_ index: Int) { replies[index].finish() }
  }

  /// A gate that holds until opened (the attach confirmation) and then reports whether the tab is still bound.
  @MainActor
  private final class Gate {
    var bound = true
    private let (stream, open) = AsyncStream<Void>.makeStream()

    func pass() async -> Bool {
      for await _ in stream {}
      return bound
    }

    func release() { open.finish() }
  }

  private func queue(_ wire: Wire, _ gate: Gate? = nil, budget: Int = Queue.budget, depth: Int = Queue.depth) -> Queue {
    Queue(budget: budget, depth: depth, gate: { await gate?.pass() ?? true }, send: { await wire.send($0) })
  }

  private func input(_ text: String) -> Queue.Item { .input(Data(text.utf8)) }

  /// Lets the queue's tasks run, for checks that something did not happen.
  private func settle() async {
    for _ in 0..<100 { await Task.yield() }
  }

  /// Cancel drops what has not gone out; input after it goes out again.
  func testCancelDropsQueuedInput() async throws {
    let wire = Wire(), gate = Gate(), queue = queue(wire, gate)
    queue.append(input("dropped"))
    await settle()
    queue.cancel()
    gate.release()
    queue.append(input("sent"))
    try await TestSupport.eventually { wire.sent == ["sent"] }
  }

  /// A tab attached again sends its new input after what its earlier attachment already took on.
  func testFollowingQueueGoesAfterTheEarlierAttachment() async throws {
    let wire = Wire(), gate = Gate(), earlier = queue(wire, gate), later = queue(wire)
    earlier.append(input("first"))
    await settle()
    later.follow(earlier)
    later.append(input("second"))
    await settle()
    XCTAssertEqual(wire.sent, [])
    gate.release()
    try await TestSupport.eventually { wire.sent == ["first", "second"] }
  }

  /// A gate that finds the tab no longer showing the terminal drops that call; later input still goes out.
  func testUnboundGateDropsTheCall() async throws {
    let wire = Wire(), gate = Gate(), queue = queue(wire, gate)
    gate.bound = false
    gate.release()
    queue.append(input("lost"))
    try await TestSupport.eventually { queue.queued == 0 }
    await settle()
    XCTAssertEqual(wire.sent, [])
    gate.bound = true
    queue.append(input("kept"))
    try await TestSupport.eventually { wire.sent == ["kept"] }
  }
}
