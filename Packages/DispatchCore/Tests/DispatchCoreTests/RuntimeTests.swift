import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import XCTest

final class RuntimeTests: XCTestCase {
    func testHelperObjectTableIsolationEpochAndRouteEndings() {
        let tableA = HelperObjectTable()
        let tableB = HelperObjectTable()

        let boxA = Box<[Api.Notify?]>([])
        let boxB = Box<[Api.Notify?]>([])
        let keyA1 = tableA.open(route: 7) { _, value in boxA.append(value) }
        let keyA2 = tableA.open(route: 8) { _, value in boxA.append(value) }
        let keyB1 = tableB.open(route: 7) { _, value in boxB.append(value) }

        XCTAssertEqual(keyA1.id, 1)
        XCTAssertEqual(keyA2.id, 2)
        XCTAssertEqual(keyB1.id, 1, "Separate tables have independent ID sequences")

        // Ending route 7 on tableA only notifies keyA1 and leaves route 8 and tableB untouched.
        tableA.end(route: 7)
        XCTAssertTrue(tableA.ended(7, epoch: keyA1.epoch))
        XCTAssertFalse(tableA.ended(8, epoch: keyA2.epoch))
        XCTAssertFalse(tableB.ended(7, epoch: keyB1.epoch))
        XCTAssertEqual(boxA.snapshot().count, 1)
        XCTAssertNil(boxA.snapshot()[0])
        XCTAssertEqual(boxB.snapshot().count, 0)

        // Ending tableA advances its epoch and resets IDs to 1 without affecting tableB.
        tableA.end()
        XCTAssertEqual(tableA.epoch, 1)
        XCTAssertEqual(tableB.epoch, 0)
        XCTAssertEqual(boxA.snapshot().count, 2)
        let keyA3 = tableA.open(route: 0) { _, _ in }
        XCTAssertEqual(keyA3.id, 1)
        XCTAssertEqual(keyA3.epoch, 1)
    }

    @MainActor
    func testChatListRegistryIsInstanceScopedAndReplaysLatestList() {
        let registryA = ChatListRegistry()
        let registryB = ChatListRegistry()

        var received: [Api.ChatList] = []
        var lostCount = 0
        let id = registryA.addObserver(route: 4, .init(
            receive: { received.append($0) },
            lost: { lostCount += 1 }
        ))

        let list = Api.ChatList(chats: [
            Api.ChatRow(chat: 101, terminal: 7),
            Api.ChatRow(chat: 102, terminal: 7), // second row for same pane must not overwrite first
            Api.ChatRow(chat: 205, terminal: 9),
        ])
        registryA.update(route: 4, epoch: 1, list: list)

        XCTAssertEqual(registryA.chatID(route: 4, pane: 7, epoch: 1), 101)
        XCTAssertEqual(registryA.chatID(route: 4, pane: 9, epoch: 1), 205)
        XCTAssertNil(registryA.chatID(route: 4, pane: 7, epoch: 2), "Stale epoch must not match")
        XCTAssertNil(registryB.chatID(route: 4, pane: 7, epoch: 1), "Independent registry must remain empty")
        XCTAssertEqual(received.count, 1)
        XCTAssertEqual(registryA.cachedList(route: 4, epoch: 1)?.chats.count, 3)

        registryA.markLost(route: 4)
        XCTAssertEqual(lostCount, 1)
        XCTAssertNil(registryA.cachedList(route: 4, epoch: 1))

        registryA.removeObserver(route: 4, id: id)
        XCTAssertFalse(registryA.hasObservers(route: 4))
    }
}

private final class Box<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T

    init(_ value: T) { self.value = value }

    func append<Element>(_ element: Element) where T == [Element] {
        lock.withLock { value.append(element) }
    }

    func snapshot() -> T {
        lock.withLock { value }
    }
}
