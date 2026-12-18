import Foundation

#if canImport(AppKit)
/// Parse only invocations whose terminal semantics we can preserve. The original
/// argv is kept for passthrough; remote command words use OpenSSH's space joining.
struct SSHInvocation: Equatable, Sendable {
    let options: [String]
    let destination: String
    let command: String?
    let forcedTTY: Bool

    /// As OpenSSH reads its arguments: options, the destination, options again unless `--` came before the
    /// destination (`ssh host -l user`), then the remote command's words.
    static func parse(_ arguments: [String], isTerminal: Bool) -> Self? {
        guard isTerminal else { return nil }
        let values = Set("BbcDEeFIiJLlmopPRw")
        let simple = Set("46AaCKkqvXxYy")
        var index = 0, tty = false
        /// One round of options from `index`: what they are, and whether `--` ended it; nil keeps ssh unchanged.
        func options() -> (kept: [String], terminated: Bool)? {
            var kept: [String] = []
            while index < arguments.count {
                let value = arguments[index]
                if value == "--" { index += 1; return (kept, true) }
                guard value.hasPrefix("-"), value != "-" else { break }
                let flags = Array(value.dropFirst())
                guard !flags.isEmpty else { return nil }
                var position = 0
                while position < flags.count {
                    let flag = flags[position]
                    if flag == "t" { tty = true; position += 1; continue }
                    // No commands, subsystem, background, multiplex management, or
                    // explicit master settings; these must go to ssh unchanged.
                    guard flag != "T", !"GNnfsVMOSQW".contains(flag) else { return nil }
                    if values.contains(flag) {
                        let argument: String
                        if position + 1 < flags.count { argument = String(flags[(position + 1)...]) }
                        else {
                            index += 1
                            guard index < arguments.count else { return nil }
                            argument = arguments[index]
                        }
                        if flag == "o" {
                            let fields = argument.split(whereSeparator: { $0 == "=" || $0.isWhitespace })
                            let key = fields.first?.lowercased() ?? ""
                            guard !["controlmaster", "controlpath", "controlpersist", "sessiontype", "requesttty", "stdinnull", "forkafterauthentication"].contains(key) else { return nil }
                            if key == "remotecommand", fields.dropFirst().map(String.init).joined(separator: " ").lowercased() != "none" { return nil }
                        }
                        kept += ["-\(flag)", argument]
                        break
                    }
                    guard simple.contains(flag) else { return nil }
                    kept.append("-\(flag)"); position += 1
                }
                index += 1
            }
            return (kept, false)
        }
        guard let first = options(), index < arguments.count, !arguments[index].isEmpty, !arguments[index].hasPrefix("-") else { return nil }
        let destination = arguments[index]
        index += 1
        var later: [String] = []
        if !first.terminated, index < arguments.count {
            guard let second = options() else { return nil }
            // Dispatch's commands put every option before the destination (`SSHShell.afterDestination`).
            later = SSHShell.afterDestination(second.kept, destination: destination, takingValues: values)
        }
        let words = Array(arguments.dropFirst(index))
        guard words.isEmpty || tty else { return nil }
        return .init(options: first.kept + later, destination: destination,
                     command: words.isEmpty ? nil : words.joined(separator: " "), forcedTTY: tty)
    }
}
#endif

struct SSHConnectionID: Hashable, Codable, Sendable {
    let rawValue: UUID
    init(_ rawValue: UUID = System.uuid()) { self.rawValue = rawValue }
}
