import Foundation
import DispatchLink
import DispatchWire
import XCTest
#if os(iOS)
@testable import DispatchMobile
#else
@testable import DispatchApp
#endif

/// The old client contracts on the current typed link. The peer controls delivery, not the link's decoder or calls.
final class HelperClientTests: RecordedCase {
    struct Notice: Equatable {
        let value: Api.Notify
        let route: UInt64
    }

    struct Peer {
        let helper: Helper
        let input: AsyncStream<[UInt8]>.Continuation
        let output: AsyncStream<[UInt8]>.Continuation
        var reads: AsyncStream<[UInt8]>.Iterator
        let notices: AsyncStream<Notice>

        init() async {
            let (bytes, input) = AsyncStream<[UInt8]>.makeStream()
            let (written, output) = AsyncStream<[UInt8]>.makeStream()
            let (notices, noted) = AsyncStream<Notice>.makeStream()
            self.input = input; self.output = output; self.reads = written.makeAsyncIterator(); self.notices = notices
            helper = Helper(chunks: bytes, send: { output.yield($0) }, stop: { input.finish() })
            await helper.onNotify { noted.yield(Notice(value: $0, route: $1)) }
        }

        mutating func read() async throws -> Api.Envelope {
            let next = await reads.next()
            let bytes = try XCTUnwrap(next)
            return try bytes.withUnsafeBytes { raw in
                var cursor = WireCursor(raw)
                let body = try XCTUnwrap(cursor.bytes())
                return try XCTUnwrap(Api.Envelope.decode(body))
            }
        }

        func write(_ values: [Api.Envelope]) {
            let bytes = WireWriter.encode { writer in values.forEach { value in writer.sized { value.write(&$0) } } }
            for byte in bytes { input.yield([byte]) }
        }

        static func call(_ command: Api.Command, number: UInt64, route: UInt64 = 0) -> Api.Envelope {
            .call(.init(route: route, call: number, part: command.id.part, command: command.id.id, params: command.encoded()))
        }

        static func notify(_ value: Api.Notify, route: UInt64) -> Api.Envelope {
            .notify(.init(route: route, part: value.id.part, notify: value.id.id, data: value.encoded()))
        }
    }

    func testRealFramesAcrossEveryReadBoundary() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        for count in [0, 1, 127, 128, 300] {
            let params = Api.SshOpenParams(destination: "user@host-" + String(repeating: "x", count: count))
            let expected = Api.SshRoute(route: UInt64(count + 1), reason: String(repeating: "é", count: count))
            let task = Task { try await helper.call(Api.Commands.SshOpen.self, params) }
            let sent = try await peer.read()
            guard case .call(let request) = sent else { return XCTFail("A call must precede its reply") }
            XCTAssertEqual(sent, Peer.call(.ssh(.open(params)), number: request.call))
            peer.write([.result(.init(route: 0, call: request.call, outcome: .ok(expected.encoded())))])
            let actual = try await task.value
            XCTAssertEqual(actual, expected)
        }
        await helper.close()
    }

    /// The initial host record moved from hello to ssh.open's result; every identity/account/carrier field survives.
    func testRealHelloPreservesWholeRecord() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let expected = Api.SshRoute(route: 7, host: .init(identity: .init(host: "host-id", boot: "boot-id", hostname: "hostname", os: "Linux", distribution: "fixture", osName: "Fixture Linux", osVersion: "1", osLabel: "Fixture Linux 1"), account: .init(uid: 1000, home: "/home/user")), transport: .init(rawValue: 1), reason: "pipe")
        let params = Api.SshOpenParams(destination: "user@hostname")
        let task = Task { try await helper.call(Api.Commands.SshOpen.self, params) }
        let sent = try await peer.read()
        XCTAssertEqual(sent, Peer.call(.ssh(.open(params)), number: 1))
        peer.write([.result(.init(route: 0, call: 1, outcome: .ok(expected.encoded())))])
        let actual = try await task.value
        XCTAssertEqual(actual, expected)
        await helper.close()
    }

    func testRealRequestAndErrorThroughAsyncTransport() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let params = Api.SshOpenParams(destination: "user@hostname")
        for outcome in [Api.Outcome.error("permission_denied: fixture"), .unsupported, .ok(Api.SshRoute(route: 9).encoded())] {
            let task = Task { try await helper.call(Api.Commands.SshOpen.self, params, route: 4) }
            guard case .call(let request) = try await peer.read() else { return XCTFail("Missing request") }
            peer.write([.result(.init(route: request.route, call: request.call, outcome: outcome))])
            switch await task.result {
            case .success(let value): XCTAssertEqual(outcome, .ok(value.encoded()))
            case .failure(let error): XCTAssertEqual(error as? LinkError, .outcome(outcome))
            }
        }
        await helper.close()
    }

    func testRealNotificationsCancelAndSuccessThroughAsyncTransport() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let params = Api.SshOpenParams(destination: "user@hostname")
        let cancelled = Task { try await helper.call(Api.Commands.SshOpen.self, params, route: 3) }
        let first = try await peer.read()
        XCTAssertEqual(first, Peer.call(.ssh(.open(params)), number: 1, route: 3))
        cancelled.cancel()
        let cancel = try await peer.read()
        XCTAssertEqual(cancel, .cancel(.init(route: 3, call: 1)))
        do { _ = try await cancelled.value; XCTFail("Cancelled request returned a value") }
        catch { XCTAssertTrue(error is CancellationError) }
        let next = Task { try await helper.call(Api.Commands.SshOpen.self, params, route: 4) }
        let second = try await peer.read()
        XCTAssertEqual(second, Peer.call(.ssh(.open(params)), number: 2, route: 4))
        let note = Api.Notify.ssh(.ended(.init(route: 12, why: "fixture ended")))
        peer.write([.result(.init(route: 3, call: 1, outcome: .ok(Api.SshRoute(route: 99).encoded()))), Peer.notify(note, route: 4), .result(.init(route: 4, call: 2, outcome: .ok(Api.SshRoute(route: 8).encoded())))])
        let actual = try await next.value
        XCTAssertEqual(actual, .init(route: 8))
        var notices = peer.notices.makeAsyncIterator()
        let notice = await notices.next()
        XCTAssertEqual(notice, .init(value: note, route: 4))
        await helper.close()
    }

    /// Binary bytes now arrive in state chunks, separately from the file's revision/root/lease metadata.
    func testBinaryReplyReturnsBothBytesAndMetadata() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let chunk = Api.StateChunk(object: 7, index: 2, data: (0..<200_000).map { UInt8(truncatingIfNeeded: $0) })
        let root = Api.StateRoot(object: 7, version: 3, count: 1, root: [1, 2, 3, 4, 5, 6, 7, 8])
        let expected = Api.FilesReadResult(path: Array("/cache/file".utf8), root: root, size: 200_000, lease: 19, revision: .init(kind: .init(rawValue: 1), size: 200_000, device: 3, inode: 4, modifiedNs: -5, changedNs: 6))
        let params = Api.FilesReadParams(object: 7, path: Array("/source/file".utf8), offset: 0, length: 200_000)
        let task = Task { try await helper.call(Api.Commands.FilesRead.self, params, route: 8) }
        let sent = try await peer.read()
        XCTAssertEqual(sent, Peer.call(.files(.read(params)), number: 1, route: 8))
        peer.write([Peer.notify(.files(.root(root)), route: 8), Peer.notify(.files(.chunk(chunk)), route: 8), .result(.init(route: 8, call: 1, outcome: .ok(expected.encoded())))])
        let actual = try await task.value
        XCTAssertEqual(actual, expected)
        var notices = peer.notices.makeAsyncIterator()
        let first = await notices.next(), second = await notices.next()
        XCTAssertEqual([first, second], [.init(value: .files(.root(root)), route: 8), .init(value: .files(.chunk(chunk)), route: 8)])
        await helper.close()
    }

    /// A large typed response is complete despite every possible byte boundary arriving separately.
    func testStreamedRepliesPreserveWholeRealHelperResults() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let expected = Api.SshRoute(route: UInt64.max, host: .init(identity: .init(host: "host", boot: "boot", hostname: String(repeating: "é", count: 512), os: "Linux"), account: .init(uid: UInt32.max, home: "/home/user")), reason: String(repeating: "fixture", count: 1024))
        let task = Task { try await helper.call(Api.Commands.SshOpen.self, .init(destination: "user@host")) }
        _ = try await peer.read()
        peer.write([.result(.init(route: 0, call: 1, outcome: .ok(expected.encoded())))])
        let actual = try await task.value
        XCTAssertEqual(actual, expected)
        await helper.close()
    }

    func testStreamProtocolFailureSurvivesConnectionCleanup() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let pending = Task { try await helper.call(Api.Commands.SshOpen.self, .init(destination: "user@host")) }
        _ = try await peer.read()
        // A sized envelope whose discriminant varint never terminates.
        peer.input.yield([1, 0x80])
        do { _ = try await pending.value; XCTFail("Malformed input answered a request") }
        catch { XCTAssertEqual(error as? LinkError, .malformed) }
        await helper.close()
    }

    /// Notifications stay typed and routed when interleaved with a call's complete response.
    func testCommonConsumerPreservesCapturedNotifications() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let expected: [Notice] = [
            .init(value: .ssh(.ended(.init(route: 21, why: "closed"))), route: 0),
            .init(value: .files(.chunk(.init(object: 7, index: UInt64.max, data: [0, 255, 195, 169]))), route: 21),
            .init(value: .mux(.tree(.init(object: 4, version: 9, tree: .init(active: 2, focus: 3, key: "fixture-server")))), route: 22),
        ]
        let task = Task { try await helper.call(Api.Commands.SshOpen.self, .init(destination: "user@host")) }
        _ = try await peer.read()
        peer.write(expected.map { Peer.notify($0.value, route: $0.route) } + [.result(.init(route: 0, call: 1, outcome: .ok(Api.SshRoute(route: 23).encoded())))])
        _ = try await task.value
        var notices = peer.notices.makeAsyncIterator()
        var actual: [Notice] = []
        for _ in expected { let next = await notices.next(); actual.append(try XCTUnwrap(next)) }
        XCTAssertEqual(actual, expected)
        await helper.close()
    }
    func testRealTopologyPreservesWholeLayoutAndNodes() async throws {
        var peer = await Peer()
        defer { peer.input.finish(); peer.output.finish() }
        let helper = peer.helper
        let left = Api.MuxLayout(x: 0, y: 0, cols: 40, rows: 24, cell: .pane(.init(id: 3)))
        let right = Api.MuxLayout(x: 41, y: 0, cols: 39, rows: 24, cell: .pane(.init(id: 4)))
        let layout = Api.MuxLayout(cols: 80, rows: 24, cell: .split(.init(axis: .init(rawValue: 1), children: [left, right])), divider: 7)
        let panes = [Api.MuxPane(id: 3, title: "shell", directory: Array("/home/user".utf8), cols: 40, rows: 24, chat: 8, activity: -9, target: "%1", busy: false), Api.MuxPane(id: 4, title: "editor", directory: Array("/work".utf8), cols: 39, rows: 24, hidden: true, busy: true)]
        let window = Api.MuxWindow(id: 2, name: "work", renamed: true, active: 4, zoomed: true, layout: layout, panes: panes, target: "@1", collapsed: true, numbered: true, visible: right)
        let tree = Api.MuxTree(active: 1, sessions: [.init(id: 1, name: "session", active: 2, windows: [window], target: "$1")], focus: 4, detached: [.init(id: 5, name: "detached", detached: true)], key: "fixture-server")
        let expected = Notice(value: .mux(.tree(.init(object: 11, version: 19, tree: tree))), route: 7)
        let task = Task { try await helper.call(Api.Commands.SshOpen.self, .init(destination: "user@host")) }
        _ = try await peer.read()
        peer.write([Peer.notify(expected.value, route: expected.route), .result(.init(route: 0, call: 1, outcome: .ok(Api.SshRoute(route: 7).encoded())))])
        _ = try await task.value
        var notices = peer.notices.makeAsyncIterator()
        let actual = await notices.next()
        XCTAssertEqual(actual, expected)
        await helper.close()
    }

}
