import DispatchCore
import Foundation
import os
import Darwin

/// A setup step that failed: what the app says, and the short reason recorded in the setup log.
struct SSHSetupFailure: LocalizedError, Sendable {
    /// The reason a host whose platform has no helper gives (SSHCoordinator remembers it for the login).
    static let unsupportedPlatform = "the helper runs on Linux or macOS on ARM64 or x86-64"
    let message: String
    let reason: String

    private static func printable(_ reason: String) -> String {
        let allowed = Set("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .,:;_/()-")
        let kept = String(reason.filter { allowed.contains($0) }.prefix(160)).trimmingCharacters(in: .whitespaces)
        return kept.isEmpty ? "unknown reason" : kept
    }

    static func permanent(_ message: String, reason: String) -> Self {
        Self(message: message, reason: printable(reason))
    }

    var errorDescription: String? { message + " (" + reason + ")" }

    /// The reason when the setup's own deadline passed.
    static let timedOut = "setup timed out"

    /// Why a helper's ssh.open started no helper (its `reason`: the helper's setup words, helper/bin/src/bootstrap.rs),
    /// as the app's own setup said it: past the setup's deadline, upstream's `timedOut` failure.
    static func fallback(_ reason: String?) -> any Error {
        guard let reason else { return HerdrFailure("The SSH helper did not identify its host.") }
        if reason == unsupportedPlatform {
            return permanent("SSH integration requires Linux on ARM64 or x86-64, or macOS on Apple silicon.", reason: unsupportedPlatform)
        }
        return reason == timedOut ? permanent("SSH integration setup timed out.", reason: timedOut) : HerdrFailure(reason)
    }
}

/// Bounded, cancellable auxiliary commands.
enum SSHCommand {
    struct Result: Codable, Sendable { let status: Int32; let output: Data; var errors: Data? = nil }
    /// Why `run` failed when it ended the command itself.
    static let timedOut = "SSH command cancelled or timed out."
    /// Why the helper's upload failed when ssh took none of it for `seconds` (the helper's words: bootstrap.rs `feed`).
    static func stalled(_ seconds: TimeInterval) -> String {
        "The helper upload stalled: ssh took none of it for \(Int(seconds)) s."
    }
    private final class Lifetime: @unchecked Sendable {
        struct State { var process: Process?; var cancelled = false }
        let state = OSAllocatedUnfairLock(initialState: State())
        func cancel() {
            let process = state.withLock {
                $0.cancelled = true
                return $0.process
            }
            if let process, process.isRunning {
                process.terminate()
                DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + .milliseconds(250)) {
                    if process.isRunning { kill(process.processIdentifier, SIGKILL) }
                }
            }
        }
    }
    /// `errors` keeps the first 64 KiB of stderr. It goes to a private file, not a pipe: an `ssh -f`
    /// master the command starts can hold its stderr open long after the command returns.
    /// `environment`: the child's whole environment, not recorded; nil inherits the app's.
    static func run(executable: String, arguments: [String], input: Data = Data(), timeout: TimeInterval = 15,
                    errors: Bool = false, environment: [String: String]? = nil, directory: String? = nil) async throws -> Result {
        struct Input: Codable { let executable: String; let arguments: [String]; let input: Data; var errors: Bool?; var directory: String? }
        let request = Input(executable: executable, arguments: arguments, input: input, errors: errors ? true : nil, directory: directory)
        return try await AppReplay.call("command", request) {
            let lifetime = Lifetime()
            let result = try await withTaskCancellationHandler {
                try Task.checkCancellation()
                return try await withCheckedThrowingContinuation { continuation in
                    DispatchQueue.global(qos: .utility).async {
                        let process = Process(), stdin = Pipe(), stdout = Pipe()
                        let log = errors ? System.temporary.appendingPathComponent("ssh-errors-" + System.uuid().uuidString) : nil
                        defer { if let log { try? FileManager.default.removeItem(at: log) } }
                        process.executableURL = URL(fileURLWithPath: executable); process.arguments = arguments
                        if let environment { process.environment = environment }
                        if let directory { process.currentDirectoryURL = URL(fileURLWithPath: directory, isDirectory: true) }
                        process.standardInput = stdin; process.standardOutput = stdout; process.standardError = FileHandle.nullDevice
                        do {
                            guard fcntl(stdin.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1) == 0 else {
                                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                            }
                            var stderr: FileHandle?
                            if let log {
                                guard FileManager.default.createFile(atPath: log.path, contents: nil, attributes: [.posixPermissions: 0o600]) else {
                                    throw POSIXError(.EIO)
                                }
                                stderr = try FileHandle(forWritingTo: log)
                                process.standardError = stderr
                            }
                            try lifetime.state.withLock { state in
                                guard !state.cancelled else { throw CancellationError() }
                                try process.run(); state.process = process
                            }
                            stdin.fileHandleForReading.closeFile(); stdout.fileHandleForWriting.closeFile(); try? stderr?.close()
                            let deadline = DispatchWorkItem { lifetime.cancel() }
                            DispatchQueue.global().asyncAfter(deadline: .now() + timeout, execute: deadline)
                            defer { deadline.cancel() }
                            DispatchQueue.global(qos: .utility).async {
                                try? stdin.fileHandleForWriting.write(contentsOf: input)
                                try? stdin.fileHandleForWriting.close()
                            }
                            var output = Data()
                            while let bytes = try stdout.fileHandleForReading.read(upToCount: 65_536), !bytes.isEmpty {
                                guard output.count + bytes.count <= 1_048_576 else {
                                    lifetime.cancel(); throw HerdrFailure("SSH command output exceeded its limit.")
                                }
                                output.append(bytes)
                            }
                            process.waitUntilExit()
                            guard !lifetime.state.withLock({ $0.cancelled }) else { throw HerdrFailure(timedOut) }
                            var captured: Data?
                            if let log {
                                let reader = try FileHandle(forReadingFrom: log)
                                defer { try? reader.close() }
                                captured = try reader.read(upToCount: 65_536) ?? Data()
                            }
                            continuation.resume(returning: Result(status: process.terminationStatus, output: output, errors: captured))
                        } catch {
                            lifetime.cancel()
                            if process.processIdentifier > 0 { process.waitUntilExit() }
                            continuation.resume(throwing: error)
                        }
                        try? stdout.fileHandleForReading.close()
                    }
                }
            } onCancel: { lifetime.cancel() }
            return result
        }
    }
}

/// Whom a remote helper says it runs as. Remote output: bounded before the app uses it.
struct SSHGreeting: Codable, Sendable {
    let version: Int
    let host: String
    let boot: String
    let uid: UInt32
    let home: String
    let capabilities: [String]
    var hostname: String? = nil
    var os: String? = nil
    var distribution: String? = nil
    var osName: String? = nil
    var profile: SSHIntegrationProfile? = nil
    var hostID: String { host + ":" + String(uid) }

    /// A remembered grant authorizes a connection, never a reported machine name; the identity a
    /// remote helper reports must still be well formed before it names hosts or paths.
    func validate() throws {
        func bounded(_ value: String, limit: Int) -> Bool {
            !value.isEmpty && value.utf8.count <= limit && !value.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
        }
        guard bounded(host, limit: 1024), bounded(boot, limit: 1024),
              bounded(home, limit: 4096), home.hasPrefix("/"), capabilities.count <= 1024,
              Set(capabilities).count == capabilities.count else {
            throw HerdrFailure("Invalid SSH helper identity.")
        }
    }
}

/// Time limits cancel the owned stream, including a remote process blocked on
/// stdin or a control socket that has stopped replying.
enum SSHTimeout {
    static let message = "The remote operation timed out. Its outcome may be uncertain; it was not retried."
    /// The timer is the recording's (System.sleep): a replay times out where its capture did, never on its own clock.
    static func run<Value: Sendable>(_ duration: Duration, _ name: String, _ file: String = #fileID,
                                     operation: @escaping @Sendable () async throws -> Value) async throws -> Value {
        try await withThrowingTaskGroup(of: Value.self) { group in
            group.addTask { try await operation() }
            group.addTask {
                try await System.sleep(for: duration, name, file)
                throw HerdrFailure(message)
            }
            defer { group.cancelAll() }
            return try await group.next()!
        }
    }
}

/// Why SSH integration fell back to a plain shell: counted for
/// Settings › General › Experiments & troubleshooting, and written to the system log (subsystem yachts.dispatch.app, category SSHSetup).
/// Reasons only, as the scripts and the app word them; never a host or an account.
@MainActor @Observable final class SSHSetupLog {
    static let shared = SSHSetupLog()
    /// This run's fallbacks by reason.
    private(set) var fallbacks: [String: Int] = [:]
    nonisolated private static let logger = Logger(subsystem: "yachts.dispatch.app", category: "SSHSetup")

    func fellBack(_ reason: String) {
        fallbacks[reason, default: 0] += 1
        Self.logger.error("SSH integration fell back to a plain shell: \(reason, privacy: .public)")
    }
}
