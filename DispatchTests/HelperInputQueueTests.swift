import os
import XCTest
@testable import DispatchApp

/// The per-tab ordered queue of `PaneBackend`, without a helper: a fake wire records what goes
/// out and answers when the test says so.
@MainActor
final class HelperInputQueueTests: XCTestCase {
  private typealias Queue = HelperInputQueue<String>

  /// Records calls in the order they went on the wire; each reply comes when the test answers it.
  @MainActor
  private final class Wire {
    var sent: [String] = []
    private var replies: [AsyncStream<Void>.Continuation] = []

    func send(_ item: String) async -> Queue.Reply? {
      sent.append(item)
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

  private func queue(_ wire: Wire, _ gate: Gate? = nil) -> Queue {
    Queue(gate: { await gate?.pass() ?? true }, idle: {}, ordered: { await wire.send($0) })
  }

  /// Lets the queue's tasks run, for checks that something did not happen.
  private func settle() async {
    for _ in 0..<100 { await Task.yield() }
  }

  /// Cancel drops what has not gone out; input after it goes out again.
  func testCancelDropsQueuedInput() async throws {
    let wire = Wire(), gate = Gate(), queue = queue(wire, gate)
    queue.append(ordered: "dropped")
    await settle()
    queue.cancel()
    gate.release()
    queue.append(ordered: "sent")
    try await TestSupport.eventually { wire.sent == ["sent"] }
  }

  /// A tab attached again sends its new input after what its earlier attachment already took on.
  func testFollowingQueueGoesAfterTheEarlierAttachment() async throws {
    let wire = Wire(), gate = Gate(), earlier = queue(wire, gate), later = queue(wire)
    earlier.append(ordered: "first")
    await settle()
    later.follow(earlier)
    later.append(ordered: "second")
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
    queue.append(ordered: "lost")
    try await TestSupport.eventually { queue.queued == 0 }
    await settle()
    XCTAssertEqual(wire.sent, [])
    gate.bound = true
    queue.append(ordered: "kept")
    try await TestSupport.eventually { wire.sent == ["kept"] }
  }

  /// Nonisolated `Sendable` queue (`MobilePaneFeed`) advances as soon as `out()` is signalled while tracking replies,
  /// and holds later items behind a barrier that never calls `out()` until finished.
  func testSendableQueueUntilSentAdvancesOnOutAndHoldsBarriers() async throws {
    typealias Work = @Sendable (_ out: @escaping @Sendable () -> Void) async -> Void
    let queue = HelperInputQueue<Work>(ordered: { work in
      await HelperInputQueue<Work>.untilSent(work)
    })
    let log = OSAllocatedUnfairLock(initialState: [String]())
    let (replyStream, releaseReply) = AsyncStream<Void>.makeStream()
    let replyWait = Task { for await _ in replyStream {} }
    let (barrierStream, releaseBarrier) = AsyncStream<Void>.makeStream()
    let barrierWait = Task { for await _ in barrierStream {} }

    queue.append(ordered: { out in
      log.withLock { $0.append("first-sent") }
      out()
      await replyWait.value
      log.withLock { $0.append("first-replied") }
    })
    queue.append(ordered: { _ in
      log.withLock { $0.append("barrier-started") }
      await barrierWait.value
      log.withLock { $0.append("barrier-done") }
    })
    queue.append(ordered: { out in
      log.withLock { $0.append("after-barrier") }
      out()
    })

    // First item signals `out()` so the barrier starts immediately while the first reply is still outstanding.
    try await TestSupport.eventually {
      log.withLock { $0 == ["first-sent", "barrier-started"] } && queue.unanswered == 1
    }
    releaseBarrier.finish()
    try await TestSupport.eventually {
      log.withLock { $0 == ["first-sent", "barrier-started", "barrier-done", "after-barrier"] }
    }
    releaseReply.finish()
    try await TestSupport.eventually {
      log.withLock { $0.last == "first-replied" } && queue.unanswered == 0
    }
  }
}
