import DispatchCore
import Foundation
import Darwin
@testable import DispatchApp

/// Test setup/cleanup reaches the host on its own ordinary SSH login: the destination, options and key the test
/// authorized (SSHTestServer.authorize), not the app's master (a host typed in a pane runs on the helper's own master,
/// which the app does not know). It never grants arbitrary execution to the helper.
enum SSHTestCommand {
    /// Each authorized destination's ssh and options, as SSHTestServer.authorize recorded them.
    nonisolated(unsafe) static var logins: [String: (executable: String, options: [String], directory: String?)] = [:]

    static func run(destination: String, argv: [String], input: Data = Data(), errors: Bool = false) async throws -> SSHCommand.Result {
        let (executable, arguments) = try login(destination, command: argv.map(HerdrLaunch.quote).joined(separator: " "))
        guard argv.first != "pkill" && argv.first != "killall" else { throw HerdrFailure("Pattern cleanup is disabled for this isolated run") }
        return try await SSHCommand.run(executable: executable, arguments: arguments, input: input, errors: errors, directory: logins[destination]?.directory)
    }

    /// The fixture's own ssh running `command` on an authorized destination, as SSHMaster.arguments runs one.
    static func login(_ destination: String, command: String) throws -> (String, [String]) {
        guard let login = logins[destination] else { throw HerdrFailure("No authorized SSH login for " + destination) }
        return (login.executable, login.options + ["-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=3",
                                                   "-T", "--", destination, "exec /bin/sh -c " + HerdrLaunch.quote(command)])
    }

    /// The production helper intentionally cannot stop an entire herdr server.
    /// A disposable fixture stops its own server through its exact private socket.
    static func stopHerdr(destination: String, socket: String) async throws {
        let stop = """
        import json, os, socket, struct, sys
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(3)
            client.connect(sys.argv[1])
            _, uid, _ = struct.unpack('3i', client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            assert uid == os.getuid()
            client.sendall(json.dumps({'id':'cleanup','method':'server.stop','params':{}}).encode()+b'\\n')
            reply = json.loads(client.makefile('rb').readline(65536))
            assert reply.get('id') == 'cleanup' and 'error' not in reply, reply
        """
        let result = try await run(destination: destination, argv: ["/usr/bin/python3", "-c", stop, socket])
        guard result.status == 0 else { throw HerdrFailure("Cannot stop the herdr fixture: " + String(decoding: result.output, as: UTF8.self)) }
    }
}

/// A Linux model-fixture process owned by its test, on its own ordinary SSH
/// login (SSHTestCommand.login). PID/start-time checks prevent cleanup from killing a reused
/// PID. No remote helper stream or production execution endpoint is involved.
@MainActor
final class SSHTestDaemon {
    private let destination: String
    private let process = Process()
    private var output: URL?
    private let pidFile: String
    private var log: FileHandle?

    init(destination: String, argv: [String], pidFile: String) async throws {
        self.destination = destination; self.pidFile = pidFile
        let launch = """
        import json, os, pathlib, sys
        os.umask(0o077)
        def started(): return pathlib.Path('/proc/self/stat').read_text().rsplit(') ', 1)[1].split()[19]
        pathlib.Path(sys.argv[1]).write_text(json.dumps({'pid':os.getpid(),'start':started()}))
        os.execv(sys.argv[2], sys.argv[2:])
        """
        let (executable, arguments) = try SSHTestCommand.login(destination, command: (["/usr/bin/python3", "-c", launch, pidFile] + argv).map(HerdrLaunch.quote).joined(separator: " "))
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = arguments
        if let directory = SSHTestCommand.logins[destination]?.directory { process.currentDirectoryURL = URL(fileURLWithPath: directory, isDirectory: true) }
        process.standardInput = FileHandle.nullDevice
        _ = try await AppReplay.call("fixture.launch", AppReplay.Launch(process)) {
            let output = System.temporary.appendingPathComponent("ssh-fixture-" + System.uuid().uuidString)
            guard FileManager.default.createFile(atPath: output.path, contents: nil, attributes: [.posixPermissions: 0o600]) else { throw POSIXError(.EIO) }
            let log = try FileHandle(forWritingTo: output)
            self.output = output; self.log = log
            process.standardOutput = log; process.standardError = log
            do { try TestSupport.start(process) }
            catch { try? log.close(); try? FileManager.default.removeItem(at: output); throw error }
            return true
        }
    }

    func waitUntilReady(marker: String = "Local Codex endpoint:") async throws {
        _ = try await AppReplay.call("fixture.ready", ["pidFile": pidFile, "marker": marker]) {
            guard let output = self.output else { throw HerdrFailure("Fixture output is unavailable") }
            try await TestSupport.eventually(timeout: .seconds(10)) {
                let attributes = try FileManager.default.attributesOfItem(atPath: output.path)
                guard (attributes[.size] as? NSNumber)?.intValue ?? 0 <= 1_048_576 else { throw HerdrFailure("Remote model fixture output exceeded its limit") }
                let text = try String(contentsOf: output, encoding: .utf8)
                if text.contains(marker) { return true }
                guard self.process.isRunning else { throw HerdrFailure("Remote model fixture exited: " + text) }
                return false
            }
            return true
        }
    }

    func stop() async {
        let terminate = """
        import json, os, pathlib, signal, sys
        path = pathlib.Path(sys.argv[1])
        if path.exists():
            value = json.loads(path.read_text())
            try:
                current = pathlib.Path('/proc/' + str(value['pid']) + '/stat').read_text().rsplit(') ', 1)[1].split()[19]
                if current == value['start']: os.kill(value['pid'], signal.SIGTERM)
            except FileNotFoundError: pass
            path.unlink(missing_ok=True)
        """
        _ = try? await SSHTestCommand.run(destination: destination, argv: ["/usr/bin/python3", "-c", terminate, pidFile])
        do {
            _ = try await AppReplay.call("fixture.stop", pidFile) {
                if process.isRunning { process.terminate() }
                let deadline = ContinuousClock.now.advanced(by: .seconds(2))
                while process.isRunning && ContinuousClock.now < deadline { try? await Task.sleep(for: .milliseconds(20)) }
                if process.isRunning { kill(process.processIdentifier, SIGKILL) }
                process.wait()
                try? log?.close(); if let output { try? FileManager.default.removeItem(at: output) }
                return true
            }
        } catch { AppReplay.fail(error) }
    }
}

/// Test-only helper for `ssh -O` checks and exits against a helper-owned OpenSSH control socket (`SSHLaunchRequest.controlPath`).
struct SSHControlMaster {
    let executable: String
    let controlPath: String
    let destination: String

    func controlArguments(_ operation: String) -> [String] {
        ["-F", "/dev/null", "-S", controlPath, "-o", "ProxyCommand=/usr/bin/false",
         "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes", "-O", operation, "--", destination]
    }
}

extension SSHLaunchRequest {
    var controlMaster: SSHControlMaster? {
        controlPath.map { SSHControlMaster(executable: shell.executable, controlPath: $0, destination: shell.destination) }
    }
}
