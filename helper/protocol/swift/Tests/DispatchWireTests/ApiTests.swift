// Construct each command, result and notification, then verify round-trip values and dispatch behavior.
import DispatchWire
import XCTest

final class ApiTests: XCTestCase {
    typealias E = ExampleParts

    func testWritersEmitDefaultsAndReadersDefaultMissingTails() {
        let value = Api.UdpOpenParams()
        value.encoded().withUnsafeBytes { raw in
            var c = WireCursor(raw)
            XCTAssertEqual(c.varint(), 0) // client: nil
            XCTAssertEqual(c.varint(), 0) // networkTimeout: nil, explicitly present
            XCTAssertFalse(c.more)
        }
        let prefix = WireWriter.encode { w in w.optional(Optional<String>.none) { w, v in w.text(v) } }
        XCTAssertEqual(Api.UdpOpenParams.decode(prefix), value)
    }

    func testAnOmittedListIsWrittenOnlyWhenItHoldsSomething() {
        let none = Api.ChatValue(harness: "Grok"), bytes = none.encoded()
        var one = none
        one.subagents = [Api.ChatSubagent(id: "a", kind: "explore", tokens: 180)]
        XCTAssertEqual(one.encoded().prefix(bytes.count + 1), bytes + [1])
        XCTAssertEqual(Api.ChatValue.decode(one.encoded()), one)
        XCTAssertEqual(Api.ChatValue.decode(bytes), none)
    }

    func testExample() throws {
        let echo = E.ExampleEcho(text: "héllo", times: .max, tags: ["a", ""], color: .green)
        let calls: [(E.Command, [UInt8])] = [
            (E.Commands.ExampleEcho.command(echo), WireWriter.encode { E.Commands.ExampleEcho.writeResult(echo, &$0) }),
            (E.Commands.ExampleStop.command(E.ExampleEmpty()), WireWriter.encode { E.Commands.ExampleStop.writeResult((), &$0) }),
            (E.Commands.OtherPing.command(E.ExampleEmpty()), WireWriter.encode { E.Commands.OtherPing.writeResult(1 << 40, &$0) }),
        ]
        let notifies: [E.Notify] = [
            .example(.tick(E.ExampleTick(at: 0, colors: [.red, E.ExampleColor(rawValue: 7)], data: [0, 255], file: [UInt8](repeating: 0x2f, count: 4096), names: [[UInt8](repeating: 0x6e, count: 255), []]))),
            .example(.count(.max)),
            .other(.names(["x", "y"])),
        ]
        var envelopes: [Api.Envelope] = []
        for (call, (command, data)) in zip(UInt64(1)..., calls) {
            envelopes.append(.call(Api.EnvelopeCall(route: 2, call: call, part: command.id.part, command: command.id.id, params: command.encoded())))
            if call == 2 { envelopes.append(.cancel(Api.EnvelopeCancel(route: 2, call: call))) }
            envelopes.append(.result(Api.EnvelopeResult(route: 2, call: call, outcome: .ok(data))))
        }
        envelopes.append(.call(Api.EnvelopeCall(route: 0, call: 1, part: 9, command: 99, params: [1])))
        envelopes.append(.result(Api.EnvelopeResult(route: 0, call: 1, outcome: .unsupported)))
        envelopes.append(.result(Api.EnvelopeResult(route: 0, call: 2, outcome: .error("gone"))))
        for notify in notifies {
            envelopes.append(.notify(Api.EnvelopeNotify(route: 0, part: notify.id.part, notify: notify.id.id, data: notify.encoded())))
        }
        let recorded = WireWriter.encode { w in envelopes.forEach { e in w.sized { e.write(&$0) } } }
        let read: [Api.Envelope] = recorded.withUnsafeBytes { raw in
            var c = WireCursor(raw)
            var out: [Api.Envelope] = []
            for _ in 0... {
                guard c.more, let bytes = c.bytes(), let e = Api.Envelope.decode(bytes) else { break }
                out.append(e)
            }
            return out
        }
        XCTAssertEqual(read, envelopes)
        var commands: [E.Command?] = [], results: [[UInt8]] = [], notified: [E.Notify?] = []
        for e in read {
            switch e {
            case .call(let c): commands.append(c.params.withUnsafeBytes { E.Command.read(c.part, c.command, $0) })
            case .result(let r): if case .ok(let data) = r.outcome { results.append(data) }
            case .notify(let n): notified.append(n.data.withUnsafeBytes { E.Notify.read(n.part, n.notify, $0) })
            case .cancel, .unknown: break
            }
        }
        XCTAssertEqual(commands, calls.map { $0.0 } + [nil])
        XCTAssertEqual(notified, notifies.map { $0 })
        XCTAssertEqual(results.count, 3)
        XCTAssertEqual(results[0].withUnsafeBytes { E.Commands.ExampleEcho.readResult($0) }, echo)
        XCTAssertNotNil(results[1].withUnsafeBytes { E.Commands.ExampleStop.readResult($0) })
        XCTAssertEqual(results[2].withUnsafeBytes { E.Commands.OtherPing.readResult($0) }, 1 << 40)
        // `path` and `name` fail fast past their maximum.
        let tick = { (file: Int, name: Int) in E.ExampleTick(file: [UInt8](repeating: 0x2f, count: file), names: [[UInt8](repeating: 0x6e, count: name)]).encoded() }
        XCTAssertEqual([tick(4096, 255), tick(4097, 255), tick(4096, 256)].map { E.ExampleTick.decode($0) != nil }, [true, false, false])
        XCTAssertEqual([E.Commands.ExampleEcho.key, E.Commands.ExampleStop.key, E.Commands.OtherPing.key], [["text", "color"], [], nil])
    }
}
