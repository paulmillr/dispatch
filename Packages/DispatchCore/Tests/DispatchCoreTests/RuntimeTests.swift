import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import XCTest

final class RuntimeTests: XCTestCase {
    func testDeterministicIDGeneratorIsSeededAndSiteIndependent() {
        let seed = UUID(uuidString: "11111111-2222-4333-8444-555555555555")!
        let a = DeterministicIDGenerator(seed: seed)
        let b = DeterministicIDGenerator(seed: seed)

        // Interleave sites in opposite orders: per-site sequences must still match identically.
        let aSite1First = a.next(site: "Chat.swift:open")
        let aSite2First = a.next(site: "SSH.swift:connect")
        let aSite1Second = a.next(site: "Chat.swift:open")

        let bSite2First = b.next(site: "SSH.swift:connect")
        let bSite1First = b.next(site: "Chat.swift:open")
        let bSite1Second = b.next(site: "Chat.swift:open")

        XCTAssertEqual(aSite1First, bSite1First)
        XCTAssertEqual(aSite1Second, bSite1Second)
        XCTAssertEqual(aSite2First, bSite2First)
        XCTAssertNotEqual(aSite1First, aSite1Second)
        XCTAssertNotEqual(aSite1First, aSite2First)
    }

    func testAppEnvironmentTaskLocalIsolationAcrossConcurrentTasks() async {
        let envA = AppEnvironment(
            clock: FixedClock(Date(timeIntervalSince1970: 1_000)),
            ids: DeterministicIDGenerator(seed: UUID(uuidString: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")!),
            readEnvironment: { $0 == "MODE" ? "alpha" : nil },
            isLowPowerMode: { true }
        )
        let envB = AppEnvironment(
            clock: FixedClock(Date(timeIntervalSince1970: 2_000)),
            ids: DeterministicIDGenerator(seed: UUID(uuidString: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb")!),
            readEnvironment: { $0 == "MODE" ? "beta" : nil },
            isLowPowerMode: { false }
        )

        async let resultA: (Date, String?, Bool) = AppEnvironment.with(envA) {
            try? await Task.sleep(for: .milliseconds(5))
            let current = AppEnvironment.current!
            return (current.now(), current.environment("MODE"), current.isLowPowerMode())
        }
        async let resultB: (Date, String?, Bool) = AppEnvironment.with(envB) {
            let current = AppEnvironment.current!
            return (current.now(), current.environment("MODE"), current.isLowPowerMode())
        }

        let (a, b) = await (resultA, resultB)
        XCTAssertEqual(a.0, Date(timeIntervalSince1970: 1_000))
        XCTAssertEqual(a.1, "alpha")
        XCTAssertEqual(a.2, true)
        XCTAssertEqual(b.0, Date(timeIntervalSince1970: 2_000))
        XCTAssertEqual(b.1, "beta")
        XCTAssertEqual(b.2, false)
        XCTAssertNil(AppEnvironment.current)
    }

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

    func testRecordingAndReplayingTransportBoundaryRoundTrip() async throws {
        let capture = HelperCaptureLog()
        let recorder = RecordingHelperTransport(log: capture) { call in
            if call.part == Api.Commands.ChatLaunches.part && call.command == Api.Commands.ChatLaunches.id {
                let result = Api.ChatLaunches(launches: [
                    Api.ChatLaunch(key: "claude", label: "Claude Code", program: "claude"),
                    Api.ChatLaunch(key: "codex", label: "Codex", program: "codex"),
                ])
                return .ok(result.encoded())
            }
            return .unsupported
        }

        let liveNotifies = Box<[Api.Notify]>([])
        let liveConn = try await recorder.open(
            role: .runtime,
            epoch: 0,
            settings: HelperTransportSettings(),
            onNotify: { notify, _ in liveNotifies.append(notify) },
            serve: { _, _ in .unsupported }
        )

        let liveLaunches = try await liveConn.helper.call(Api.Commands.ChatLaunches.self, .init(), route: 0)
        XCTAssertEqual(liveLaunches.launches.map(\.key), ["claude", "codex"])

        recorder.push(.ssh(.rtt(Api.SshRtt(route: 3, rtt: 42))), route: 0)
        try await Task.sleep(for: .milliseconds(20))
        XCTAssertEqual(liveNotifies.snapshot().count, 1)

        await liveConn.helper.close()
        _ = await liveConn.ended.value

        // Serialize and reload the capture log — proving zero in-process references or global state.
        let encoded = try capture.encoded()
        let reloaded = try HelperCaptureLog.decoded(from: encoded)

        let replayer = ReplayingHelperTransport(log: reloaded)
        let replayedNotifies = Box<[Api.Notify]>([])
        let replayConn = try await replayer.open(
            role: .runtime,
            epoch: 0,
            settings: HelperTransportSettings(),
            onNotify: { notify, _ in replayedNotifies.append(notify) },
            serve: { _, _ in .unsupported }
        )

        let replayedLaunches = try await replayConn.helper.call(Api.Commands.ChatLaunches.self, .init(), route: 0)
        XCTAssertEqual(replayedLaunches.launches.map(\.key), ["claude", "codex"])

        try await Task.sleep(for: .milliseconds(20))
        XCTAssertEqual(replayedNotifies.snapshot().count, 1)
        if case .ssh(.rtt(let rtt))? = replayedNotifies.snapshot().first {
            XCTAssertEqual(rtt.route, 3)
            XCTAssertEqual(rtt.rtt, 42)
        } else {
            XCTFail("Expected replayed ssh.rtt notification")
        }

        await replayConn.helper.close()
        _ = await replayConn.ended.value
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
