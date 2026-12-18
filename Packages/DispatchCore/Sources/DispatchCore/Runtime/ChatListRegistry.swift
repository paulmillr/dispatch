import DispatchWire
import Foundation

/// Instance-scoped chat list hub tracking per-route pane-to-chat bindings, the latest `Api.ChatList` snapshot,
/// and ordered list observers. Replaces process-global mutable dictionaries so multiple compositions or parallel
/// tests never share or leak route state.
@MainActor
public final class ChatListRegistry {
    public struct Observer {
        public let receive: (Api.ChatList) -> Void
        public let lost: () -> Void

        public init(receive: @escaping (Api.ChatList) -> Void, lost: @escaping () -> Void) {
            self.receive = receive
            self.lost = lost
        }
    }

    private var chatsByRoute: [UInt64: (epoch: UInt64, panes: [UInt16: UInt32])] = [:]
    private var lastListsByRoute: [UInt64: (epoch: UInt64, list: Api.ChatList)] = [:]
    private var observersByRoute: [UInt64: [(id: UInt64, observer: Observer)]] = [:]
    private var nextObserverID: UInt64 = 0

    public init() {}

    @discardableResult
    public func addObserver(route: UInt64, _ observer: Observer) -> UInt64 {
        nextObserverID &+= 1
        let id = nextObserverID
        observersByRoute[route, default: []].append((id, observer))
        return id
    }

    public func removeObserver(route: UInt64, id: UInt64) {
        observersByRoute[route]?.removeAll { $0.id == id }
        if observersByRoute[route]?.isEmpty == true {
            observersByRoute[route] = nil
        }
    }

    public func hasObservers(route: UInt64) -> Bool {
        observersByRoute[route]?.isEmpty == false
    }

    public func cachedList(route: UInt64, epoch: UInt64) -> Api.ChatList? {
        guard let cached = lastListsByRoute[route], cached.epoch == epoch else { return nil }
        return cached.list
    }

    public func chatID(route: UInt64, pane: UInt16, epoch: UInt64) -> UInt32? {
        guard let entry = chatsByRoute[route], entry.epoch == epoch else { return nil }
        return entry.panes[pane]
    }

    /// Applies an incoming `Api.ChatList` for `route` at `epoch` (or `nil` if oversized) and notifies observers.
    /// `beforeNotifying` runs after updating internal tables and before notifying route observers.
    public func update(route: UInt64, epoch: UInt64, list: Api.ChatList?, beforeNotifying: () -> Void = {}) {
        let observers = observersByRoute[route]?.map(\.observer) ?? []
        guard let list else {
            chatsByRoute[route] = nil
            lastListsByRoute[route] = nil
            beforeNotifying()
            for observer in observers { observer.lost() }
            return
        }
        var panes: [UInt16: UInt32] = [:]
        for row in list.chats {
            if let terminal = row.terminal, panes[terminal] == nil {
                panes[terminal] = row.chat
            }
        }
        chatsByRoute[route] = (epoch, panes)
        lastListsByRoute[route] = (epoch, list)
        beforeNotifying()
        for observer in observers { observer.receive(list) }
    }

    /// Marks `route` lost and clears cached bindings and lists for that route.
    public func markLost(route: UInt64) {
        chatsByRoute[route] = nil
        lastListsByRoute[route] = nil
        let observers = observersByRoute[route]?.map(\.observer.lost) ?? []
        for lost in observers { lost() }
    }

    public func clearCachedList(route: UInt64) {
        lastListsByRoute[route] = nil
    }

    public func reset() {
        chatsByRoute.removeAll()
        lastListsByRoute.removeAll()
        observersByRoute.removeAll()
        nextObserverID = 0
    }
}
