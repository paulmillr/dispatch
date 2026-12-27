import DispatchCore
import Foundation
import XCTest

final class ChatSessionCoreTests: XCTestCase {
    func testSendRoutingMatchesPromptSteerQueueOutboxInvariants() {
        var ctx = ChatSendContext(
            phase: .detached,
            hasRoute: true,
            hasTerminal: true,
            working: false,
            sending: false,
            hasQueuedRows: false,
            waitingForUser: false,
            terminalAttached: true,
            loadingHistory: false
        )
        // Unverified always routes to offline outbox.
        XCTAssertEqual(ctx.route(steer: false), .outbox)
        XCTAssertEqual(ctx.route(steer: true, command: true), .outbox)

        // Verified and idle routes prompt and command directly to prompt.
        ctx.phase = .verified
        XCTAssertTrue(ctx.isIdle)
        XCTAssertEqual(ctx.route(steer: false), .prompt)
        XCTAssertEqual(ctx.route(steer: false, command: true), .prompt)

        // With queued rows: ordinary prompts queue behind them, but commands still run immediately if idle.
        ctx.hasQueuedRows = true
        XCTAssertEqual(ctx.route(steer: false), .queue)
        XCTAssertEqual(ctx.route(steer: false, command: true), .prompt)

        // While working with terminal attached: steer goes to .steer, ordinary prompt goes to .queue, command queues (never steered).
        ctx.hasQueuedRows = false
        ctx.working = true
        XCTAssertFalse(ctx.isIdle)
        XCTAssertEqual(ctx.route(steer: true), .steer)
        XCTAssertEqual(ctx.route(steer: false), .queue)
        XCTAssertEqual(ctx.route(steer: true, command: true), .queue)

        // Detached terminal cannot steer or send prompts directly.
        ctx.terminalAttached = false
        XCTAssertEqual(ctx.route(steer: true), .queue)
        ctx.working = false
        XCTAssertEqual(ctx.route(steer: false), .queue)
    }

    func testDeliveryPolicyAndProcessIdentityInvariants() {
        XCTAssertTrue(ChatDeliveryPolicy.isUncertainHelperCode("uncertain"))
        XCTAssertTrue(ChatDeliveryPolicy.isUncertainHelperCode("connection_closed"))
        XCTAssertFalse(ChatDeliveryPolicy.isUncertainHelperCode("input"))
        XCTAssertFalse(ChatDeliveryPolicy.isUncertainHelperCode("terminal_unavailable"))

        XCTAssertFalse(ChatDeliveryPolicy.isQueueUploadUncertain(helperCode: "shell_command"))
        XCTAssertFalse(ChatDeliveryPolicy.isQueueUploadUncertain(helperCode: "permission_denied"))
        XCTAssertTrue(ChatDeliveryPolicy.isQueueUploadUncertain(helperCode: "internal_error"))
        XCTAssertTrue(ChatDeliveryPolicy.isQueueUploadUncertain(helperCode: nil))

        XCTAssertTrue(ChatDeliveryPolicy.isShellCommand("  !git status", isCommand: true))
        XCTAssertFalse(ChatDeliveryPolicy.isShellCommand("/model", isCommand: true))
        XCTAssertFalse(ChatDeliveryPolicy.isShellCommand("!hello", isCommand: false))
        // The app sends only what no queue takes; the rest goes also while it is offline.
        XCTAssertTrue(ChatDeliveryPolicy.runsFromApp("!git status", isCommand: true, nativeQueue: false))
        XCTAssertTrue(ChatDeliveryPolicy.runsFromApp("/compact", isCommand: true, nativeQueue: true), "Codex's queue holds messages only")
        XCTAssertFalse(ChatDeliveryPolicy.runsFromApp("/compact", isCommand: true, nativeQueue: false))
        XCTAssertFalse(ChatDeliveryPolicy.runsFromApp("go on", isCommand: false, nativeQueue: true))
        XCTAssertFalse(ChatDeliveryPolicy.lacksQueue(nativeQueue: true, code: "not_ready", attempts: 2), "it may only be starting")
        XCTAssertTrue(ChatDeliveryPolicy.lacksQueue(nativeQueue: true, code: "not_ready", attempts: 3))
        XCTAssertFalse(ChatDeliveryPolicy.lacksQueue(nativeQueue: false, code: "not_ready", attempts: 9), "the host's store")

        XCTAssertTrue(ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: false, conversation: "conv-1"))
        XCTAssertFalse(ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: true, conversation: "conv-1"))
        XCTAssertFalse(ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: false, conversation: ""))
        XCTAssertFalse(ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: false, conversation: nil))

        let p1 = ChatProcessIdentity(verifiedPID: 100, start: [1234, 56], executable: "/bin/claude")
        XCTAssertNotNil(p1)
        XCTAssertNil(ChatProcessIdentity(verifiedPID: nil, start: [1234, 56], executable: "/bin/claude"))
        XCTAssertTrue(p1!.matches(pid: 100, start: [1234, 56], executable: "/bin/claude"))
        XCTAssertFalse(p1!.matches(pid: 101, start: [1234, 56], executable: "/bin/claude"))
        XCTAssertFalse(p1!.matches(nil))
    }

    func testOutboxItemStateCodableFormatCompatibility() throws {
        let helperID = UUID(uuidString: "12345678-1234-4321-8765-123456789abc")!
        let states: [ChatOutboxItemState] = [
            .waiting,
            .adding,
            .queued(id: "q-1", revision: 7, helper: helperID),
            .uncertain("maybe sent"),
            .paused("stopped"),
        ]
        for state in states {
            let encoded = try JSONEncoder().encode(state)
            let decoded = try JSONDecoder().decode(ChatOutboxItemState.self, from: encoded)
            XCTAssertEqual(decoded, state)
        }
        // Verify exact serialized JSON key names match pre-extraction ChatOutboxItem.State.
        let queuedJSON = String(decoding: try JSONEncoder().encode(ChatOutboxItemState.queued(id: "q-1", revision: 7, helper: helperID)), as: UTF8.self)
        XCTAssertTrue(queuedJSON.contains("\"queued\""))
        XCTAssertTrue(queuedJSON.contains("\"revision\":7"))
        XCTAssertTrue(queuedJSON.contains("\"helper\""))
    }

    func testReconcileQueueVolatileHeadMarkedUncertainWhileBehindHeadResetsToWaiting() {
        let oldHelper = UUID()
        let newHelper = UUID()
        let item1 = UUID()
        let item2 = UUID()
        let proc = ChatProcessIdentity(pid: 42, start: [1, 2], executable: "claude")

        // Volatile (unnamed conversation) queue lost on helper restart; turn was NOT undrained.
        let steps = ChatQueueReconciler.reconcile(
            items: [
                .init(id: item1, conversation: nil, process: proc, state: .queued(id: "old-1", revision: 1, helper: oldHelper)),
                .init(id: item2, conversation: nil, process: proc, state: .queued(id: "old-2", revision: 2, helper: oldHelper)),
            ],
            snapshot: [],
            currentConversation: nil,
            currentProcess: proc,
            helperToken: newHelper,
            nativeQueue: false,
            undrained: false,
            isDelivered: { _ in false },
            carries: { _, _ in false }
        )

        XCTAssertEqual(steps, [
            .init(id: item1, action: .markUncertain),
            .init(id: item2, action: .resetToWaiting),
        ])
    }

    func testReconcileQueueUndrainedOpenTurnResetsHeadToWaitingSafely() {
        let oldHelper = UUID()
        let newHelper = UUID()
        let item1 = UUID()
        let proc = ChatProcessIdentity(pid: 42, start: [1, 2], executable: "claude")

        // Same open working turn was still running when link dropped -> head was never drained.
        let steps = ChatQueueReconciler.reconcile(
            items: [
                .init(id: item1, conversation: nil, process: proc, state: .queued(id: "old-1", revision: 1, helper: oldHelper)),
            ],
            snapshot: [],
            currentConversation: nil,
            currentProcess: proc,
            helperToken: newHelper,
            nativeQueue: false,
            undrained: true,
            isDelivered: { _ in false },
            carries: { _, _ in false }
        )

        XCTAssertEqual(steps, [.init(id: item1, action: .resetToWaiting)])
    }

    func testReconcileQueueDurableStoreRemovesMissingAndAttachesPresent() {
        let oldHelper = UUID()
        let newHelper = UUID()
        let deliveredID = UUID()
        let stillQueuedID = UUID()
        let wrongConvID = UUID()
        let wrongProcID = UUID()
        let procA = ChatProcessIdentity(pid: 10, start: [1], executable: "claude")
        let procB = ChatProcessIdentity(pid: 20, start: [2], executable: "claude")

        let steps = ChatQueueReconciler.reconcile(
            items: [
                .init(id: wrongConvID, conversation: "conv-old", process: procA, state: .waiting),
                .init(id: wrongProcID, conversation: "conv-cur", process: procB, state: .waiting),
                .init(id: deliveredID, conversation: "conv-cur", process: procA, state: .queued(id: "h-1", revision: 1, helper: oldHelper)),
                .init(id: stillQueuedID, conversation: "conv-cur", process: procA, state: .queued(id: "h-2", revision: 1, helper: oldHelper)),
            ],
            snapshot: [.init(id: "h-2", revision: 5)],
            currentConversation: "conv-cur",
            currentProcess: procA,
            helperToken: newHelper,
            nativeQueue: false,
            undrained: false,
            isDelivered: { _ in false },
            carries: { _, _ in false }
        )

        XCTAssertEqual(steps, [
            .init(id: wrongConvID, action: .pauseWrongConversation),
            .init(id: wrongProcID, action: .pauseWrongProcess),
            .init(id: deliveredID, action: .remove),
            .init(id: stillQueuedID, action: .attachToHelper(id: "h-2", revision: 5, helper: newHelper)),
        ])
    }

    func testDrainPlannerHoldsHelperQueueForMultipleItemsAndRespectsShellBarrier() {
        let a = UUID(), b = UUID(), shell = UUID(), afterShell = UUID()
        let items: [ChatQueueDrainCandidate] = [
            .init(id: a, state: .waiting, isShell: false),
            .init(id: b, state: .waiting, isShell: false),
            .init(id: shell, state: .waiting, isShell: true),
            .init(id: afterShell, state: .waiting, isShell: false),
        ]

        // Stopped queue pauses everything.
        let stoppedPlan = ChatQueueReconciler.planDrain(items: items, hasStoppedPause: true, nativeQueue: false)
        XCTAssertTrue(stoppedPlan.waitingToMirror.isEmpty)
        XCTAssertNil(stoppedPlan.shellCandidate)

        // Core-held queue with 2 waiting items before shell takes a hold and stops at the shell barrier.
        let plan = ChatQueueReconciler.planDrain(items: items, hasStoppedPause: false, nativeQueue: false)
        XCTAssertEqual(plan.waitingToMirror, [a, b])
        XCTAssertTrue(plan.shouldHoldHelperQueue)
        XCTAssertEqual(plan.shellCandidate, shell)

        // Native queue (Codex) never takes a hold.
        let nativePlan = ChatQueueReconciler.planDrain(items: items, hasStoppedPause: false, nativeQueue: true)
        XCTAssertFalse(nativePlan.shouldHoldHelperQueue)

        // Shell command cannot run while an earlier item is still mirrored in the helper queue.
        let mirroredItems: [ChatQueueDrainCandidate] = [
            .init(id: a, state: .queued(id: "q1", revision: 1, helper: UUID()), isShell: false),
            .init(id: shell, state: .waiting, isShell: true),
        ]
        XCTAssertFalse(ChatQueueReconciler.canRunShell(shell, in: mirroredItems, isIdle: true, helperQueueEmpty: true))
        XCTAssertTrue(ChatQueueReconciler.canRunShell(shell, in: [.init(id: shell, state: .waiting, isShell: true)], isIdle: true, helperQueueEmpty: true))
        // The shell item gone, no longer a shell command, or paused: nothing runs.
        XCTAssertFalse(ChatQueueReconciler.canRunShell(shell, in: [.init(id: a, state: .waiting, isShell: false)], isIdle: true, helperQueueEmpty: true))
        XCTAssertFalse(ChatQueueReconciler.canRunShell(shell, in: [.init(id: shell, state: .waiting, isShell: false)], isIdle: true, helperQueueEmpty: true))
        XCTAssertFalse(ChatQueueReconciler.canRunShell(shell, in: [.init(id: shell, state: .paused("Stopped"), isShell: true)], isIdle: true, helperQueueEmpty: true))
    }

    func testAdoptProcessBindsUnboundWaitingItemsAndPausesMismatchedProcess() {
        let unbound = UUID(), same = UUID(), other = UUID()
        let procA = ChatProcessIdentity(pid: 1, start: [1], executable: "claude")
        let procB = ChatProcessIdentity(pid: 2, start: [2], executable: "claude")

        let steps = ChatQueueReconciler.adoptProcess(
            items: [
                (unbound, .waiting, nil),
                (same, .waiting, procA),
                (other, .waiting, procB),
            ],
            currentProcess: procA
        )

        XCTAssertEqual(steps, [
            .init(id: unbound, action: .adopt(procA)),
            .init(id: other, action: .pauseWrongProcess),
        ])
    }
}
