import Foundation

/// Keeps cancelled work observable until its callback has actually returned.
/// Clearing a submission's UI state is not a completion barrier for actor calls.
@MainActor
final class ChatOperations {
    private struct Operation {
        let session: UUID?
        let owner: ObjectIdentifier?
        let task: Task<Void, Never>
    }
    private var operations: [UUID: Operation] = [:]

    @discardableResult
    func run(for session: UUID? = nil, owner: AnyObject? = nil, _ body: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let id = System.uuid()
        let task = Task<Void, Never> { [weak self] in
            await body()
            self?.operations.removeValue(forKey: id)
        }
        operations[id] = Operation(session: session, owner: owner.map(ObjectIdentifier.init), task: task)
        return task
    }

    func pending(for session: UUID? = nil) -> Int {
        operations.values.filter { session == nil || $0.session == nil || $0.session == session }.count
    }

    /// Cancel this consumer's work; its caller can join exactly the work already accepted.
    func cancel(owner: AnyObject) -> [Task<Void, Never>] {
        let tasks = operations.values.filter { $0.owner == ObjectIdentifier(owner) }.map(\.task)
        for task in tasks { task.cancel() }
        return tasks
    }

    func cancel(for session: UUID) {
        for operation in operations.values where operation.session == session { operation.task.cancel() }
    }

    func wait(for session: UUID? = nil) async {
        while true {
            let tasks = operations.values.filter { session == nil || $0.session == nil || $0.session == session }.map(\.task)
            if tasks.isEmpty { return }
            for task in tasks { await task.value }
        }
    }
}
