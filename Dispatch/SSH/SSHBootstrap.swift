import Foundation
import CryptoKit
import os
import Darwin

/// A setup step that failed: what the app says, and the short reason the login prints as it falls back (and the
/// setup log records). `given` is the reason a remote script gave; a failure without one (the channel dropped) may
/// pass on another attempt.
struct SSHSetupFailure: LocalizedError, Sendable {
    /// The reason a host whose platform has no helper gives (SSHCoordinator remembers it for the login).
    static let unsupportedPlatform = "the helper runs on Linux or macOS on ARM64 or x86-64"
    let message: String
    let reason: String
    let given: String?
    /// Fails the same way again whatever is retried.
    var permanent = false
    /// The helper's exit status when it ended before it greeted (126: its folder cannot run programs, also when the
    /// install found that out first); nil for every other failure.
    var exitStatus: Int32?

    init(_ message: String, reason: String, given: String?) {
        self.message = message
        self.reason = SSHBootstrapScript.printable(reason)
        self.given = given
    }

    static func permanent(_ message: String, reason: String) -> Self {
        var failure = Self(message, reason: reason, given: reason)
        failure.permanent = true
        return failure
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

    /// `root`'s folder cannot run programs (mounted noexec or blocked by policy): the helper is there and verifies,
    /// but nothing may start it there.
    static func cannotRun(_ root: SSHBootstrapScript.Root, runtimeDirectory: String?) -> Self {
        exited(status: 126, stderr: "", root: root, runtimeDirectory: runtimeDirectory)
    }

    /// A helper that ended before it answered `hello`: the text the iPhone gives too (`SSHBootstrapScript.launchFailure`).
    /// Permanent for 126 (the folder cannot run programs), 127 (it could not be started) and a setup step's own
    /// `dispatch-setup:` reason; any other status (`connect` gave up waiting for the login's bus on a slow host) may pass
    /// on another attempt, and keeps its text for when that fails too.
    static func exited(status: Int32, stderr: String, root: SSHBootstrapScript.Root, runtimeDirectory: String?) -> Self {
        var text = SSHBootstrapScript.launchFailure(status: status, stderr: stderr, root: root, runtimeDirectory: runtimeDirectory)
        // The login prints the reason inside "(…);": no sentence's full stop there.
        if text.hasSuffix("."), !text.hasSuffix("...") { text.removeLast() }
        var failure: Self
        if status == 126 || status == 127 || SSHBootstrapScript.reason(stderr) != nil {
            failure = permanent("The SSH helper could not start.", reason: text)
        } else {
            failure = Self("The SSH helper could not start.", reason: text, given: nil)
        }
        failure.exitStatus = status
        return failure
    }

    /// A home folder that cannot run programs, with a usable runtime folder the grant may not use: agent hooks and the
    /// typed launch functions of the login's shell run `~/.dispatch/bin/dispatch-helper`, which cannot run there.
    static var hooksNeedHome: Self {
        var failure = permanent("The SSH helper could not start.", reason: hooksNeedHomeReason)
        failure.exitStatus = 126
        return failure
    }

    /// Why agent hooks are not installed on a host whose helper runs from the runtime folder.
    static let hooksUnavailable =
        "Agent hooks are unavailable on this host: they run ~/.dispatch/bin/dispatch-helper, and its home folder cannot run programs."

    static let hooksNeedHomeReason =
        "The home folder cannot run programs (noexec mount or policy), and agent hooks need it: turn hooks off for this host to use the helper"

    /// The reason any error gives the login: a setup step's own, else the error's words.
    static func reason(_ error: Error) -> String {
        if let failure = error as? SSHSetupFailure { return failure.reason }
        if error is CancellationError { return "setup was cancelled" }
        return SSHBootstrapScript.printable((error as? LocalizedError)?.errorDescription ?? String(describing: error))
    }

    /// Whether one more attempt may pass: a script's transient reason, a failure that gave none, or an error from the
    /// channel itself; never a cancellation or a permanent failure.
    static func transient(_ error: Error) -> Bool {
        if error is CancellationError { return false }
        guard let failure = error as? SSHSetupFailure else { return true }
        return !failure.permanent && SSHBootstrapScript.transient(failure.given)
    }
}

enum SSHBootstrap {
    /// The host path the app keeps for a helper path: absolute as it is, else under `home`.
    static func hostPath(_ path: String, home: String) -> String {
        path.hasPrefix("/") ? path : home + "/" + path
    }

    /// Test runs (DISPATCH_CAPTURE set for this app) trace remote helpers too: the remote login and
    /// `connect` export DISPATCH_CAPTURE=$HOME/<captureDirectory>/<its file name> (helper-%p.rpl.zst: every remote
    /// helper, nested ones included, writes its own file); the tests collect that directory after each case.
    /// Set in capture runs only: replay keeps the recorded value, so the command sent is the recorded one.
    static var capturePath: String? {
        System.process("environment", "DISPATCH_CAPTURE") { System.environment("DISPATCH_CAPTURE") }
    }

    /// The remote folder of a capture path: a digest of its directory (a test case's staging folder), so shared hosts
    /// keep cases apart.
    static func captureDirectory(_ path: String) -> String {
        let directory = URL(fileURLWithPath: path).deletingLastPathComponent().path
        return ".cache/dispatch-capture/" + SHA256.hash(data: Data(directory.utf8)).prefix(6).map { String(format: "%02x", $0) }.joined()
    }
    static var captureExport: String {
        capturePath.map { path in
            let directory = captureDirectory(path), name = URL(fileURLWithPath: path).lastPathComponent
            return "mkdir -p \"$HOME/\(directory)\" && export DISPATCH_CAPTURE=\"$HOME/\(directory)/\(name)\"\n"
        } ?? ""
    }

    static func validSessionID(_ id: String) -> Bool {
        id.utf8.count == 24 && id.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    static var privateDirectoryScript: String { SSHBootstrapScript.privateDirectoryScript }

    static func cachePreamble(digest: String) -> String { SSHBootstrapScript.cachePreamble(digest: digest) }

    /// A helper upload fails when ssh takes none of it for this long, however long it runs (the helper's UPLOAD_STALL,
    /// helper/bin/src/bootstrap.rs).
    static let uploadStall: TimeInterval = 25

    /// Releases the waiting login: the helper's path, or (`relativePath` nil) why the app's setup failed, which the
    /// login shows as it falls back. A per-process pending name: a retry never trips over an earlier attempt's file.
    static func publish(sessionID: String, relativePath: String?, reason: String? = nil) -> String {
        precondition(validSessionID(sessionID))
        let value = relativePath ?? "unavailable: " + SSHBootstrapScript.printable(reason ?? "setup did not finish")
        return privateDirectoryScript + """

        enter_private sessions
        enter_private '\(sessionID)'
        test ! -e ready && test ! -L ready || fail "session already released"
        (set -C; printf '%s\\n' \(HerdrLaunch.quote(value)) > "ready.$$") || fail "cannot write the ready file"
        mv -f "ready.$$" ready || fail "cannot release the session"
        """
    }
}

/// Bounded, cancellable auxiliary commands. Authentication remains on the
/// original terminal; these commands always use SSHMaster's no-dial fallback,
/// except automatic reconnect's BatchMode login (SSHReconnectLogin.authenticateSilently).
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
    /// `environment`: the child's whole environment (`SSHMaster.processEnvironment`), not recorded (its names are in
    /// the arguments); nil inherits the app's.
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

/// Why SSH integration fell back to a plain shell, and which setup steps needed a second attempt: counted for
/// Settings › General › Experiments & troubleshooting, and written to the system log (subsystem yachts.dispatch.app, category SSHSetup).
/// Reasons only, as the scripts and the app word them; never a host or an account.
@MainActor @Observable final class SSHSetupLog {
    static let shared = SSHSetupLog()
    /// This run's fallbacks by reason.
    private(set) var fallbacks: [String: Int] = [:]
    private(set) var retries = 0
    nonisolated private static let logger = Logger(subsystem: "yachts.dispatch.app", category: "SSHSetup")

    func fellBack(_ reason: String) {
        fallbacks[reason, default: 0] += 1
        Self.logger.error("SSH integration fell back to a plain shell: \(reason, privacy: .public)")
    }

    nonisolated static func retried(_ step: String, _ reason: String) {
        logger.notice("SSH integration setup step \(step, privacy: .public) failed once (\(reason, privacy: .public)); trying again")
        Task { @MainActor in shared.retries += 1 }
    }
}
