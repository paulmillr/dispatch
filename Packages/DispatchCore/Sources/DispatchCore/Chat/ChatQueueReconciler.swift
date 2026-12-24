import Foundation

/// Persistence-compatible state of a device-tracked outbox item.
/// Case names and associated-value labels match `ChatOutboxItem.State` exactly so stored Codable records stay compatible.
public enum ChatOutboxItemState: Codable, Equatable, Sendable {
    /// On the device only: waits for the link and a verified conversation.
    case waiting
    /// `queue.add` sent; its reply is outstanding.
    case adding
    /// In the queue of the helper process `helper` (a session's client token) as `id` at `revision`.
    case queued(id: String, revision: UInt64, helper: UUID)
    /// The helper may or may not have delivered it: the user checks the thread, then sends or discards it.
    case uncertain(String)
    /// Refused, stopped, or typed for another conversation: edit, send or discard.
    case paused(String)

    public var pauseReason: String? {
        switch self {
        case .uncertain(let reason), .paused(let reason): reason
        case .waiting, .adding, .queued: nil
        }
    }

    public var helperID: String? {
        if case .queued(let id, _, _) = self { return id }
        return nil
    }
}

/// Minimal item snapshot passed into `ChatQueueReconciler.reconcile(...)`.
public struct ChatQueueReconcileItem: Equatable, Sendable {
    public let id: UUID
    public let conversation: String?
    public let process: ChatProcessIdentity?
    public let state: ChatOutboxItemState

    public init(id: UUID, conversation: String?, process: ChatProcessIdentity?, state: ChatOutboxItemState) {
        self.id = id
        self.conversation = conversation
        self.process = process
        self.state = state
    }

    public var pauseReason: String? { state.pauseReason }
}

/// Minimal snapshot of a single helper-side queued item.
public struct ChatHelperQueueEntry: Equatable, Sendable {
    public let id: String
    public let revision: UInt64

    public init(id: String, revision: UInt64) {
        self.id = id
        self.revision = revision
    }
}

/// Deterministic reconciliation decision for one outbox item after re-verification.
public enum ChatQueueReconcileAction: Equatable, Sendable {
    case pauseWrongConversation
    case pauseWrongProcess
    case attachToHelper(id: String, revision: UInt64, helper: UUID)
    case remove
    case markUncertain
    case resetToWaiting
}

public struct ChatQueueReconcileStep: Equatable, Sendable {
    public let id: UUID
    public let action: ChatQueueReconcileAction

    public init(id: UUID, action: ChatQueueReconcileAction) {
        self.id = id
        self.action = action
    }
}

/// Candidate item evaluated during a queue drain pass.
public struct ChatQueueDrainCandidate: Equatable, Sendable {
    public let id: UUID
    public let state: ChatOutboxItemState
    public let isShell: Bool

    public init(id: UUID, state: ChatOutboxItemState, isShell: Bool) {
        self.id = id
        self.state = state
        self.isShell = isShell
    }
}

/// Deterministic plan for a single queue drain pass.
public struct ChatQueueDrainPlan: Equatable, Sendable {
    /// Ordered waiting non-shell items before the first waiting shell command to mirror via `queue.add`.
    public let waitingToMirror: [UUID]
    /// Whether the helper queue should be held while mirroring multiple items (`!nativeQueue && waiting.count > 1`).
    public let shouldHoldHelperQueue: Bool
    /// Waiting shell command eligible to execute if all prior items are mirrored/cleared and the agent is idle.
    public let shellCandidate: UUID?

    public init(waitingToMirror: [UUID], shouldHoldHelperQueue: Bool, shellCandidate: UUID?) {
        self.waitingToMirror = waitingToMirror
        self.shouldHoldHelperQueue = shouldHoldHelperQueue
        self.shellCandidate = shellCandidate
    }
}

/// Action taken when adopting a newly verified process binding onto waiting outbox items.
public enum ChatProcessAdoptionAction: Equatable, Sendable {
    case adopt(ChatProcessIdentity)
    case pauseWrongProcess
}

public struct ChatProcessAdoptionStep: Equatable, Sendable {
    public let id: UUID
    public let action: ChatProcessAdoptionAction

    public init(id: UUID, action: ChatProcessAdoptionAction) {
        self.id = id
        self.action = action
    }
}

/// Pure, deterministic reconciliation and drain planner for device/local chat queues ↔ remote helper queues.
/// Preserves the core delivery invariant: never send a message twice, pause as uncertain whenever delivery
/// cannot be established across a dropped connection, and never deliver to a different process or conversation.
public enum ChatQueueReconciler {
    /// Reconciles device outbox items against the helper's queue snapshot after connection verification.
    public static func reconcile(
        items: [ChatQueueReconcileItem],
        snapshot: [ChatHelperQueueEntry],
        currentConversation: String?,
        currentProcess: ChatProcessIdentity?,
        helperToken: UUID,
        nativeQueue: Bool,
        undrained: Bool,
        isDelivered: (UUID) -> Bool,
        carries: (ChatHelperQueueEntry, UUID) -> Bool
    ) -> [ChatQueueReconcileStep] {
        var steps: [ChatQueueReconcileStep] = []
        var claimed = Set<String>()
        var head = true

        for item in items {
            if let typed = item.conversation, let currentConversation, typed != currentConversation, item.pauseReason == nil {
                steps.append(.init(id: item.id, action: .pauseWrongConversation))
                continue
            }
            if let process = item.process, !process.matches(currentProcess), item.pauseReason == nil {
                steps.append(.init(id: item.id, action: .pauseWrongProcess))
                continue
            }
            guard case .queued(let id, _, let helper) = item.state else { continue }

            let durable = ChatDeliveryPolicy.isHelperQueueStored(nativeQueue: nativeQueue, conversation: item.conversation)
            let match = snapshot.first {
                $0.id == id && !claimed.contains($0.id) && (helper == helperToken || nativeQueue || durable)
            } ?? (durable ? nil : snapshot.first { !claimed.contains($0.id) && carries($0, item.id) })

            if let match {
                claimed.insert(match.id)
                steps.append(.init(id: item.id, action: .attachToHelper(id: match.id, revision: match.revision, helper: helperToken)))
            } else if durable || isDelivered(item.id) || helper == helperToken {
                steps.append(.init(id: item.id, action: .remove))
            } else if head && !undrained {
                steps.append(.init(id: item.id, action: .markUncertain))
            } else {
                steps.append(.init(id: item.id, action: .resetToWaiting))
            }
            head = false
        }
        return steps
    }

    /// Plans which waiting items to mirror in this pass, whether to hold the helper queue, and which shell command (if any) waits next.
    public static func planDrain(
        items: [ChatQueueDrainCandidate],
        hasStoppedPause: Bool,
        nativeQueue: Bool
    ) -> ChatQueueDrainPlan {
        guard !hasStoppedPause else {
            return ChatQueueDrainPlan(waitingToMirror: [], shouldHoldHelperQueue: false, shellCandidate: nil)
        }
        let shellIndex = items.firstIndex { $0.isShell && $0.state == .waiting }
        let prefixSlice = items[..<(shellIndex ?? items.endIndex)]
        let waiting = prefixSlice.filter { $0.state == .waiting }.map(\.id)
        let hold = !nativeQueue && waiting.count > 1
        return ChatQueueDrainPlan(
            waitingToMirror: waiting,
            shouldHoldHelperQueue: hold,
            shellCandidate: shellIndex.map { items[$0].id }
        )
    }

    /// Checks whether a planned shell command can run now after mirroring finishes.
    public static func canRunShell(
        _ shellID: UUID,
        in items: [ChatQueueDrainCandidate],
        isIdle: Bool,
        helperQueueEmpty: Bool
    ) -> Bool {
        // The shell item must still be there, still a shell command and still waiting (deleted, edited or paused: no).
        guard isIdle, helperQueueEmpty,
              let index = items.firstIndex(where: { $0.id == shellID && $0.isShell && $0.state == .waiting })
        else { return false }
        return !items[..<index].contains(where: { $0.state == .adding || $0.state.helperID != nil })
    }

    /// Adopts a newly verified agent process onto waiting items queued before binding, and pauses items typed for another process.
    public static func adoptProcess(
        items: [(id: UUID, state: ChatOutboxItemState, process: ChatProcessIdentity?)],
        currentProcess: ChatProcessIdentity?
    ) -> [ChatProcessAdoptionStep] {
        guard let currentProcess else { return [] }
        var steps: [ChatProcessAdoptionStep] = []
        for item in items where item.state == .waiting {
            if item.process == nil {
                steps.append(.init(id: item.id, action: .adopt(currentProcess)))
            } else if item.process != currentProcess {
                steps.append(.init(id: item.id, action: .pauseWrongProcess))
            }
        }
        return steps
    }
}
