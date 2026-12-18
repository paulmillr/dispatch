import DispatchWire
import Foundation

/// Instance-scoped registry of open protocol objects and part-level notification listeners.
/// Replaces process-global mutable object tables so each helper context owns its own epoch,
/// object IDs, route endings, and listener subscriptions.
public final class HelperObjectTable: @unchecked Sendable {
    public struct Key: Hashable, Sendable {
        public let id: UInt32
        public let epoch: UInt64
        public let route: UInt64

        public init(id: UInt32, epoch: UInt64, route: UInt64) {
            self.id = id
            self.epoch = epoch
            self.route = route
        }
    }

    public typealias Handler = @Sendable (Key, Api.Notify?) -> Void
    public typealias Listener = @Sendable (Api.Notify, UInt64) -> Void

    private struct TableState {
        var next: UInt32 = 0
        var open: [UInt32: (route: UInt64, handler: Handler)] = [:]
        var parts: [UInt16: [(id: UUID, listener: Listener)]] = [:]
        var epoch: UInt64 = 0
    }

    private struct GoneState {
        var epoch: UInt64 = 0
        var routes: Set<UInt64> = []
    }

    private let tableLock = NSLock()
    private var tableState = TableState()

    private let goneLock = NSLock()
    private var goneState = GoneState()

    public init() {}

    /// Registers a listener for notifications of `part` that are not bound to a specific object ID.
    @discardableResult
    public func listen(part: UInt16, _ listener: @escaping Listener) -> UUID {
        let id = UUID()
        tableLock.withLock {
            tableState.parts[part, default: []].append((id, listener))
        }
        return id
    }

    /// Removes a previously registered part listener.
    public func unlisten(part: UInt16, id: UUID) {
        tableLock.withLock {
            tableState.parts[part]?.removeAll { $0.id == id }
            if tableState.parts[part]?.isEmpty == true {
                tableState.parts[part] = nil
            }
        }
    }

    public func open(route: UInt64, _ handler: @escaping Handler) -> Key {
        tableLock.withLock {
            tableState.next &+= 1
            precondition(tableState.open[tableState.next] == nil, "object ids wrapped around onto an open one")
            tableState.open[tableState.next] = (route, handler)
            return Key(id: tableState.next, epoch: tableState.epoch, route: route)
        }
    }

    /// Removes `object` from the table and returns the epoch it was open on, or `nil` if already closed/expired.
    @discardableResult
    public func close(_ object: Key) -> UInt64? {
        tableLock.withLock {
            guard tableState.epoch == object.epoch, tableState.open[object.id]?.route == object.route else { return nil }
            let existed = tableState.open.removeValue(forKey: object.id) != nil
            return existed ? tableState.epoch : nil
        }
    }

    public var epoch: UInt64 {
        tableLock.withLock { tableState.epoch }
    }

    public var openCount: Int {
        tableLock.withLock { tableState.open.count }
    }

    public func deliver(_ notify: Api.Notify, route: UInt64, epoch: UInt64) {
        guard let object = Self.object(notify) else {
            let listeners: [Listener] = tableLock.withLock {
                guard tableState.epoch == epoch else { return [] }
                return (tableState.parts[notify.id.part] ?? []).map(\.listener)
            }
            for listener in listeners {
                listener(notify, route)
            }
            return
        }
        let handler: Handler? = tableLock.withLock {
            guard tableState.epoch == epoch, let value = tableState.open[object], value.route == route else { return nil }
            return value.handler
        }
        handler?(Key(id: object, epoch: epoch, route: route), notify)
    }

    /// Whether host `route` of `epoch`'s helper has already ended.
    public func ended(_ route: UInt64, epoch: UInt64) -> Bool {
        guard route != 0 else { return false }
        return goneLock.withLock { goneState.epoch == epoch && goneState.routes.contains(route) }
    }

    /// Ends all open objects belonging to a single remote route.
    public func end(route: UInt64) {
        let currentEpoch = tableLock.withLock { tableState.epoch }
        goneLock.withLock {
            if goneState.epoch != currentEpoch {
                goneState = GoneState(epoch: currentEpoch, routes: [])
            }
            goneState.routes.insert(route)
        }
        let handlers: [(Key, Handler)] = tableLock.withLock {
            tableState.open.keys.sorted()
                .filter { tableState.open[$0]?.route == route }
                .compactMap { id in
                    guard let value = tableState.open.removeValue(forKey: id) else { return nil }
                    return (Key(id: id, epoch: tableState.epoch, route: route), value.handler)
                }
        }
        for (key, handler) in handlers {
            handler(key, nil)
        }
    }

    /// Ends the current helper link, notifies all open objects with `nil`, resets IDs, and advances `epoch`.
    public func end() {
        let handlers: [(Key, Handler)] = tableLock.withLock {
            let snapshot = tableState.open.map {
                (Key(id: $0.key, epoch: tableState.epoch, route: $0.value.route), $0.value.handler)
            }
            tableState.open = [:]
            tableState.next = 0
            tableState.epoch &+= 1
            return snapshot
        }
        for (key, handler) in handlers {
            handler(key, nil)
        }
    }

    /// Extracts the object ID from an object-scoped notification, or `nil` for part-level notifications.
    public static func object(_ notify: Api.Notify) -> UInt32? {
        switch notify {
        case .pty(.state(let v)): v.object
        case .pty(.event(let v)): v.object
        case .pty(.history(let v)): v.object
        case .mux(.backends(let v)): v.object
        case .mux(.tree(let v)): v.object
        case .mux(.gone(let v)): v.object
        case .files(.listing(let v)): v.object
        case .files(.progress(let v)): v.object
        case .git(.state(let v)): v.object
        case .chat(.list(let v)): v.object
        case .chat(.listing(let v)): v.object
        case .chat(.records(let v)): v.object
        case .chat(.catalog(let v)): v.object
        case .chat(.text(let v)): v.object
        default: nil
        }
    }
}
