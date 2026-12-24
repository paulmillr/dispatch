// The Swift side of the link test (helper/protocol/swift/conformance `link`): the app's surface over stdin and stdout
// (`Helper(input: 0, output: 1)`) against the Rust host there. It makes its calls in the order the host expects, the
// second on the route the first gave back; one it cancels once the host's notification says the host has it. It writes
// what came back to the report file (argument 1), one per line, values re-encoded in hex: the host compares them with
// what it sent.

import DispatchLink
import DispatchWire

#if canImport(Glibc)
import Glibc
#elseif canImport(Darwin)
import Darwin
#endif

func hex(_ bytes: [UInt8]) -> String {
    bytes.map { String($0 >> 4, radix: 16) + String($0 & 15, radix: 16) }.joined()
}

signal(SIGPIPE, SIG_IGN)
let helper = Helper(input: 0, output: 1)
let (noted, note) = AsyncStream<String>.makeStream()
await helper.onNotify { n, route in note.yield("notify \(route) \(n.id.part) \(n.id.id) \(hex(n.encoded()))") }
var notes: [String] = []

/// Its line: the result re-encoded, or how the call failed.
func line<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64 = 0) async -> String {
    do {
        let result = try await helper.call(command, params, route: route)
        return "\(C.name) \(route) result \(hex(WireWriter.encode { C.writeResult(result, &$0) }))"
    } catch LinkError.outcome(let o) {
        return "\(C.name) \(route) outcome \(hex(o.encoded()))"
    } catch {
        return "\(C.name) \(route) \(error is CancellationError ? "cancelled" : "\(error)")"
    }
}

let open = Api.SshOpenParams(destination: "user@host")
let opened = try await helper.call(Api.Commands.SshOpen.self, open)
var lines = ["ssh.open 0 result \(hex(opened.encoded()))"]
lines.append(await line(Api.Commands.StatsGet.self, Api.StatsGetParams(), route: opened.route))
lines.append(await line(Api.Commands.UdpOpen.self, Api.UdpOpenParams()))
lines.append(await line(Api.Commands.UdpClose.self, Api.UdpCloseParams(port: 60001)))
let closing = Task { await line(Api.Commands.SshClose.self, opened) }
for await n in noted {
    notes.append(n)
    if notes.count == 3 { break }
}
closing.cancel()
lines.append(await closing.value)
lines.append(await line(Api.Commands.SshOpen.self, open))

guard let file = fopen(CommandLine.arguments[1], "w") else { exit(5) }
fputs((lines + notes).joined(separator: "\n") + "\n", file)
fclose(file)
exit(0)
