import Foundation

/// Resolves an unwrapped executable from PATH for the `--ssh-launch` upgrade shim,
/// skipping current or retired Dispatch shims retained by persistent shells.
struct ShellCommandWrapper: Equatable, Sendable {
    let name: String
    let arguments: [String]

    static let ssh = Self(name: "ssh", arguments: ["--ssh-launch"])

    /// Resolve the user's PATH, including empty entries, without re-entering
    /// current or retired Dispatch shims retained by persistent shells.
    func executable(in environment: [String: String]) -> String? {
        (environment["PATH"] ?? "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
            .split(separator: ":", omittingEmptySubsequences: false)
            .map { URL(fileURLWithPath: ($0.isEmpty ? "." : String($0)) + "/" + name).path }
            .first { path in
                var directory: ObjCBool = false
                guard FileManager.default.fileExists(atPath: path, isDirectory: &directory),
                      !directory.boolValue, FileManager.default.isExecutableFile(atPath: path) else { return false }
                if let file = FileHandle(forReadingAtPath: path) {
                    defer { try? file.close() }
                    if let bytes = try? file.read(upToCount: 1024), String(decoding: bytes, as: UTF8.self).contains(arguments.joined(separator: " ")) { return false }
                }
                return true
            }
    }
}
