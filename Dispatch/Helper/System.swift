import Foundation
#if canImport(AppKit)
import TermApple

/// I/O with what runs outside the app (files other processes write, processes, the machine), as the app's side of
/// captures: each operation is a `system.call` over the helper link (AppReplay). Recording does it and the helper keeps
/// what came back; replay asks the helper replaying the recorded case and runs nothing. The pane's terminals are the
/// helper's (spec "Protocol": helper handles all ptys); a terminal the app runs itself (the in-app engine's pty, `pty`)
/// is a journal ticket of its own.
enum System {
    /// Nested waits run their checks under the outer condition and share its semantic checkpoint.
    @TaskLocal static var polling = false

    /// The machine as the app and its tests know it; nothing else reads it (test/xcode.py checks). While testing these
    /// are paths in the run's private root (DISPATCH_TEST_ROOT), the same on every Mac: recordings name no machine's
    /// paths and replay anywhere. Only a Debug build (or a benchmark's, DISPATCH_BENCHMARK) tests: a Release app takes no
    /// home, PATH or helper from DISPATCH_TESTING in the environment it was launched from.
    #if DEBUG || DISPATCH_BENCHMARK
    static let testing = ProcessInfo.processInfo.environment["DISPATCH_TESTING"] == "1"
    #else
    static let testing = false
    #endif
    private static let root = testing ? ProcessInfo.processInfo.environment["DISPATCH_TEST_ROOT"].map { URL(fileURLWithPath: $0) } : nil

    /// The account's home; while testing the test home (a fresh one without the runner's root).
    static let home = !testing ? URL(fileURLWithPath: NSHomeDirectory())
        : root?.appendingPathComponent("home") ?? FileManager.default.temporaryDirectory.appendingPathComponent("dispatch-home-" + uuid().uuidString)

    static let temporary = root?.appendingPathComponent("tmp") ?? FileManager.default.temporaryDirectory

    /// A public pathname to the actual protected account home. Fixture checks still inspect the same files.
    static var account: URL {
        precondition(testing)
        let target = URL(fileURLWithPath: Launch.Machine.current.home ?? NSHomeDirectory())
        let alias = temporary.deletingLastPathComponent().appendingPathComponent("account", isDirectory: true)
        do {
            if !FileManager.default.fileExists(atPath: alias.path) {
                try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: target)
            }
            precondition(alias.resolvingSymlinksInPath().path == target.resolvingSymlinksInPath().path,
                         "Fixture account reference targets another directory")
        } catch { preconditionFailure("Cannot prepare fixture account reference (code \((error as NSError).code))") }
        return alias
    }
    static let host = "hostname" // The same declared public test-world host as the native helper.

    /// The checkout the tests run from (fixtures, scripts, test tools), through the runner's link in its root.
    static let checkout = root?.appendingPathComponent("checkout")
        ?? URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()

    /// The app bundle, its executable and resources; while testing seen through the checkout link when the bundle was
    /// built inside the checkout.
    static let bundle = linked(Bundle.main.bundleURL)
    static let executable = linked(Bundle.main.executableURL ?? Bundle.main.bundleURL)
    static let resources = linked(Bundle.main.resourceURL ?? Bundle.main.bundleURL)
    static func linked(_ url: URL) -> URL {
        guard root != nil, let target = try? FileManager.default.destinationOfSymbolicLink(atPath: checkout.path),
              url.path.hasPrefix(target + "/") else { return url }
        let linked = checkout.appendingPathComponent(String(url.path.dropFirst(target.count + 1)))
        precondition(FileManager.default.fileExists(atPath: linked.path)
                     && linked.resolvingSymlinksInPath().path == url.resolvingSymlinksInPath().path,
                     "Fixture reference targets another file")
        return linked
    }

    /// A path with its links resolved (a disk read: through the checkout link it names this Mac's checkout):
    /// replay answers the recorded one.
    static func resolve(_ url: URL) -> URL { URL(fileURLWithPath: AppReplay.made(kind: "resolve." + url.path) { url.resolvingSymlinksInPath().path }) }

    /// The machine and the account the app runs as, also while testing: the account's name (the tests' ssh logins), its
    /// own home (where the app must not write; the loopback sshd's remote home), shell and whether login is quiet; the
    /// machine's name (what OSC 7 names) and memory (terminal buffer limits). Replay answers the recorded ones. While
    /// testing the memory is a fixed 16 GiB, the same on every Mac: recordings do not tell this Mac's.
    struct Machine: Codable {
        let name: String, home: URL, shell: String?, quiet: Bool, host: String, memory: UInt64
        /// What the terminal engine reads of the machine.
        var launch: Launch.Machine {
            // While testing, a terminal the app runs itself starts in the test home and without login(1), which would
            // set the account's own HOME, print a "Last login" line naming this Mac and write the account's login records.
            .init(name: name, home: System.testing ? System.home.path : home.path, shell: shell, quiet: quiet,
                  executable: System.executable.path, host: host, login: !System.testing)
        }
    }
    static var machine: Machine {
        let live = { () -> Machine in
            let machine = Launch.Machine.current
            return Machine(name: machine.name ?? NSUserName(), home: testing ? account : URL(fileURLWithPath: machine.home ?? NSHomeDirectory()),
                           shell: machine.shell, quiet: machine.quiet, host: testing ? host : machine.host,
                           memory: testing ? 16 << 30 : ProcessInfo.processInfo.physicalMemory)
        }
        return AppReplay.made(kind: "machine", live)
    }

    /// This process's environment (what processes it starts inherit), as the app has set it up (Home.isolate).
    static var inherited: [String: String] { ProcessInfo.processInfo.environment }
    static func environment(_ name: String) -> String? { inherited[name] }

    /// Where processes find programs; while testing (Home.isolate sets it) the checkout's test tools, a test VM's,
    /// Homebrew's, then the system's.
    static let path = testing
        ? checkout.appendingPathComponent("build/test-tools/bin").path + ":/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        : environment("PATH") ?? "/usr/bin:/bin"

    /// Every id the app makes (rows, layout, tabs, paths, tokens): replay makes the same ones, per site (its file, function
    /// and what it is for) in order.
    static func uuid(for key: String = "", _ file: String = #fileID, _ function: String = #function) -> UUID {
        AppReplay.made(file + ":" + function + "\u{0}" + key) ?? UUID()
    }

    /// Recording reads the wall clock. Replay uses one logical clock within its recorded causal steps, so extra
    /// timer reads cannot consume future dates or jump back to the machine's current date.
    static func date(_ file: String = #fileID, _ function: String = #function) -> Date { AppReplay.made(kind: "date." + file + ":" + function) { Date() } }

    /// This process's id as the recording saw it (tests stand in for an agent with their own process).
    static var pid: pid_t { AppReplay.made(kind: "pid") { getpid() } }
    /// This process's user id as the recording saw it (the processes it owns are the account's).
    static var uid: uid_t { AppReplay.made(kind: "uid") { getuid() } }

    /// State other processes change (their table entries, files, a server's answers), asked any number of times:
    /// recording asks it live; replay answers what the recording got for the same name and input, in order (past the
    /// recording's last: that one again, a poll asking more often).
    nonisolated(nonsending) static func observe<Value: Codable>(_ name: String, _ input: some Encodable, _ body: () async throws -> Value) async throws -> Value {
        try await AppReplay.call("observe." + name, input, body)
    }

    /// An action on what runs outside the app (write its file, signal it): done live when recording, its recorded
    /// outcome replayed.
    /// Inside a test's polling condition it is a read, asked as often as the test polls (upstream System.act).
    nonisolated(nonsending) static func act<Value: Codable>(_ name: String, _ input: some Encodable, _ body: () async throws -> Value) async throws -> Value {
        if polling { return try await observe(name, input, body) }
        return try await AppReplay.call(name, input, body)
    }

    /// A wait before the app's next request (polling, backoff, a grace period). Never recorded: replay waits as the app
    /// asks (spec: replays never wait because the recording waited; `name` and `file` say where it waits).
    nonisolated(nonsending) static func sleep(for duration: Duration, _ name: String, woken: Bool = false,
                                              _ file: String = #fileID) async throws {
        try await Task.sleep(for: duration)
    }

    /// A wait that ends on a shared clock: the first multiple of `grid`, counted from one origin per launch, at least
    /// `minimum` from now. Waits on the same grid end together however their loops drifted (this Mac's samples, every
    /// SSH host's, their latency probes and process lists), and on multiples of each other (60 s probes on 15 s or 2 s
    /// samples) whenever a tick is shared: one CPU wake, and over SSH one radio burst, instead of one each. The019
    /// scheduling policy is retained; the helper-owned capture boundary records I/O, not waits (mosh.md:499-506).
    nonisolated(nonsending) static func sleep(for minimum: Duration, on grid: Duration, _ name: String,
                                              _ file: String = #fileID) async throws {
        let wait = {
            guard grid > .zero else { return try await Task.sleep(for: minimum) }
            let tick = tick(after: ContinuousClock.now - gridOrigin, minimum: minimum, grid: grid)
            try await Task.sleep(until: gridOrigin + tick, tolerance: min(grid / 10, .seconds(1)))
        }
        try await wait()
    }
    /// A loop's wait between samples on the shared clock (above): its next tick of `interval` at least half of one away,
    /// so a sample taken off the grid (a viewer that opened, a reconnect) moves onto it within one and a half intervals.
    nonisolated(nonsending) static func sleep(every interval: Duration, _ name: String, _ file: String = #fileID) async throws {
        try await sleep(for: interval / 2, on: interval, name, file)
    }
    private static let gridOrigin = ContinuousClock.now
    /// The shared clock's next tick, as time since its origin: the first multiple of `grid` at least `minimum` after `now`.
    static func tick(after now: Duration, minimum: Duration, grid: Duration) -> Duration {
        grid * max(0, ((now + minimum) / grid).rounded(.up))
    }

    /// Signals another process (a test's fixture or tool): the outcome is recorded.
    @discardableResult
    static func signal(_ pid: pid_t, _ number: Int32) async -> Int32 {
        (try? await act("signal", [pid, number]) { kill(pid, number) }) ?? -1
    }

    struct Exit: Codable { let status: Int32, output: Data }
    /// A process run to its end (a test's tool): its status and standard output, recorded.
    static func run(_ process: Process) async throws -> Exit {
        try await act("process.run", AppReplay.Launch(process)) {
            let output = Pipe()
            process.standardOutput = output
            try process.run()
            let data = output.fileHandleForReading.readDataToEndOfFile()
            process.wait()
            return Exit(status: process.terminationStatus, output: data)
        }
    }

    /// A process a test drives (another client of a server): its start, its input and its end are recorded
    /// actions and whether it still runs is observed; replay starts nothing.
    final class Child: @unchecked Sendable {
        let process: Process
        private let input = Pipe(), name: String
        init(_ process: Process) async throws {
            (self.process, name) = (process, ([process.executableURL?.path ?? ""] + (process.arguments ?? [])).joined(separator: " "))
            process.standardInput = input
            _ = try await act("child.run", name) { try process.run(); return true }
        }
        func write(_ data: Data) async throws {
            _ = try await act("child.write", [name, String(decoding: data, as: UTF8.self)]) {
                try input.fileHandleForWriting.write(contentsOf: data)
                return true
            }
        }
        var running: Bool { get async { (try? await observe("child.running", name) { process.isRunning }) ?? false } }
        /// Ends its input and waits for it to exit on its own.
        @discardableResult
        func finish() async -> Int32 {
            (try? await act("child.finish", name) { try input.fileHandleForWriting.close(); process.wait(); return process.terminationStatus }) ?? -1
        }
        /// Terminates it if it still runs.
        func stop() async {
            _ = try? await act("child.stop", name) { process.terminate(); process.wait(); return true }
        }
    }

    /// What the OS reports about another process (its table entry, arguments, files), read where the app cannot wait
    /// (its process checks run inside synchronous code): a value of its name and input, the recording's in order.
    static func process<Value: Codable>(_ name: String, _ input: some Encodable, _ body: () -> Value) -> Value {
        AppReplay.made(kind: "process." + name, input: input, body)
    }

    /// Pty.journal: what the process prints, what is typed and its end (upstream System.pty, without its renderer child:
    /// this app has none). Recording, the process runs and its ticket gets its output and exit; replaying, none runs and
    /// the ticket's recorded rows feed the pty's handlers.
    static func pty(_ launch: Launch) throws -> Pty.Journal? {
        // The command identifies the process (the environment carries this run's paths).
        let input = [launch.directory ?? ""] + launch.argv
        guard let ticket = try AppReplay.open(kind: "pty", input: AppReplay.value(input)) else { return nil }
        final class Terminal: @unchecked Sendable {
            var closed = false
            var read: Pty.Read = { _ in }, exit: Pty.Exit = { _ in }
        }
        let terminal = Terminal(), lock = NSLock()
        let output = DispatchQueue(label: "yachts.dispatch.system.pty")
        func record(_ body: () throws -> Void) { do { try body() } catch { AppReplay.fail(error) } }
        return Pty.Journal(replaying: ticket.replaying, observe: { read, exit in
            (terminal.read, terminal.exit) = (read, exit)
            guard ticket.replaying else {
                return ({ bytes in record { try ticket.emit(kind: "output", value: AppReplay.value(Data(buffer: bytes))) }; terminal.read(bytes) },
                        { status in record { try ticket.emit(kind: "exit", value: AppReplay.value(status)) }; terminal.exit(status) })
            }
            record {
                ticket.through(output)
                try ticket.listen({ event in
                    switch event.kind {
                    case "in.output": output.async { AppReplay.bytes(event.value).withUnsafeBytes { terminal.read($0.bindMemory(to: UInt8.self)) } }
                    case "in.exit":
                        // Empty: the app hung up first, so the process ended without its exit reaching the app.
                        guard let status = try? AppReplay.decode(Int32.self, event.value) else { return }
                        output.async { DispatchQueue.main.async { MainActor.assumeIsolated { terminal.exit(status) } } }
                    default: AppReplay.fail(HelperFailure(code: "replay", message: "Unexpected pty journal event: " + event.kind))
                    }
                }, failed: { _ in })
            }
            return ({ _ in }, { _ in })
        }, write: { bytes, accepted in
            record { try ticket.action(kind: "input", value: AppReplay.value(Data(bytes))) }
            // A full pty refuses a write (its child stopped reading): the refusal is the OS's answer, read where the write
            // cannot wait (a writer loops on it), so a value of the write's, not a row arriving after it.
            return ticket.unseen ? accepted : process("pty.accepted", ticket.id) { accepted }
        },
        // Its window is the app's own (nothing here waits for a size: no renderer child draws for it).
        resize: { _ in },
        hangup: {
            guard lock.withLock({ () -> Bool in defer { terminal.closed = true }; return !terminal.closed }) else { return }
            record { try ticket.action(kind: "hangup") }
            // The exit after a hangup never reaches the app: the lifetime ends here.
            if !ticket.replaying { record { try ticket.emit(kind: "exit") } }
        },
        // A process that never started (unseen) has what the OS reports live: nothing.
        process: { live in ticket.unseen ? live : process("pty.process", ticket.id) { live } },
        foreground: { live in ticket.unseen ? live : process("pty.foreground", ticket.id) { live } })
    }

    /// A file another process writes (a fixture's state).
    static func read(_ url: URL) async throws -> Data { try await observe("file", url.path) { try Data(contentsOf: url) } }

    static func exists(_ url: URL) async -> Bool {
        (try? await observe("file.exists", url.path) { FileManager.default.fileExists(atPath: url.path) }) ?? false
    }

    /// A filesystem object's identity without following its final symlink. Download replacement approval is bound to
    /// this object, so something another process puts at the same pathname is never removed in its place.
    static func identity(_ url: URL) async -> FileIdentity? {
        try? await observe("file.identity", url.path) {
            var value = stat()
            guard lstat(url.path, &value) == 0 else { return nil }
            return FileIdentity(device: UInt64(bitPattern: Int64(value.st_dev)), inode: UInt64(value.st_ino))
        }
    }

    /// A file's or folder's permission bits (a test checking what an install left).
    static func permissions(_ url: URL) async throws -> Int {
        try await observe("file.mode", url.path) {
            try ((FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue)
                ?? { throw CocoaError(.fileReadUnknown) }()
        }
    }

    /// A directory another process changes: its entries' names.
    static func list(_ url: URL) async throws -> [String] {
        try await observe("file.list", url.path) { try FileManager.default.contentsOfDirectory(atPath: url.path) }
    }

    /// Changes to files other processes use (a fixture's, a remote account's): recorded actions.
    static func remove(_ url: URL) async throws {
        _ = try await act("file.remove", url.path) { try FileManager.default.removeItem(at: url); return true }
    }

    static func move(_ url: URL, to target: URL) async throws {
        _ = try await act("file.move", [url.path, target.path]) { try FileManager.default.moveItem(at: url, to: target); return true }
    }

    /// Replaces exactly the object the save panel approved. The downloaded item first moves beside the destination
    /// (also supporting another volume), then an atomic exchange puts it in place. If the destination changed across
    /// either identity check, the exchange is undone and the new occupant is left untouched.
    static func replace(_ url: URL, at target: URL, replacing expected: FileIdentity) async throws {
        struct Input: Codable { let source: String; let target: String; let expected: FileIdentity; let beside: String }
        let beside = target.deletingLastPathComponent().appendingPathComponent(".Dispatch-download-" + uuid().uuidString)
        let input = Input(source: url.path, target: target.path, expected: expected, beside: beside.path)
        _ = try await act("file.replace", input) {
            func identity(_ path: String) -> FileIdentity? {
                var value = stat()
                guard lstat(path, &value) == 0 else { return nil }
                return FileIdentity(device: UInt64(bitPattern: Int64(value.st_dev)), inode: UInt64(value.st_ino))
            }
            func changed() -> CocoaError {
                CocoaError(.fileWriteFileExists, userInfo: [NSFilePathErrorKey: target.path])
            }
            guard identity(target.path) == expected else { throw changed() }
            try FileManager.default.moveItem(at: url, to: beside)
            var swapped = false
            do {
                guard identity(target.path) == expected else { throw changed() }
                guard renamex_np(beside.path, target.path, UInt32(RENAME_SWAP)) == 0 else {
                    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                }
                swapped = true
                guard identity(beside.path) == expected else {
                    guard renamex_np(beside.path, target.path, UInt32(RENAME_SWAP)) == 0 else {
                        throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                    }
                    swapped = false
                    throw changed()
                }
                do {
                    try FileManager.default.removeItem(at: beside)
                } catch {
                    // The replacement is already safely installed. Move the approved old object back into the
                    // staging folder when possible, so its normal cleanup can remove it without reporting failure.
                    try? FileManager.default.moveItem(at: beside, to: url)
                    if FileManager.default.fileExists(atPath: beside.path) { throw error }
                }
                return true
            } catch {
                // Before a successful exchange, put the download back for the caller's normal staging cleanup.
                if !swapped, FileManager.default.fileExists(atPath: beside.path),
                   !FileManager.default.fileExists(atPath: url.path) {
                    try? FileManager.default.moveItem(at: beside, to: url)
                }
                throw error
            }
        }
    }

    /// A copy made by the app itself (a clone on APFS): what it may read and the processes it starts may not.
    static func copy(_ url: URL, to target: URL) async throws {
        _ = try await act("file.copy", [url.path, target.path]) { try FileManager.default.copyItem(at: url, to: target); return true }
    }

    static func link(_ url: URL, to target: URL) async throws {
        _ = try await act("file.link", [url.path, target.path]) {
            try FileManager.default.createSymbolicLink(at: url, withDestinationURL: target)
            return true
        }
    }

    static func directory(_ url: URL) async throws {
        _ = try await act("file.directory", url.path) {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            return true
        }
    }

    /// A file's or folder's mode (a test's file or folder others can write, then made private again).
    static func permissions(_ url: URL, _ mode: Int) async throws {
        struct Input: Encodable { let path: String; let permissions: Int }
        _ = try await act("file.permissions", Input(path: url.path, permissions: mode)) {
            try FileManager.default.setAttributes([.posixPermissions: mode], ofItemAtPath: url.path)
            return true
        }
    }

    /// A file's or folder's modification date (a test's leftover made old). Recorded by its path only: the date is
    /// computed from the clock, which a replay reads differently, and would make every replay's input a new one.
    static func modified(_ url: URL, _ date: Date) async throws {
        _ = try await act("file.modified", url.path) {
            try FileManager.default.setAttributes([.modificationDate: date], ofItemAtPath: url.path)
            return true
        }
    }

    /// The recorded input holds the content itself (bytes; the capture is compressed).
    static func write(_ data: Data, to url: URL, permissions: Int? = nil) async throws {
        struct Input: Encodable { let path: String; let bytes: Data; let permissions: Int? }
        _ = try await act("file.write", Input(path: url.path, bytes: data, permissions: permissions)) {
            try data.write(to: url, options: .atomic)
            if let permissions { try FileManager.default.setAttributes([.posixPermissions: permissions], ofItemAtPath: url.path) }
            return true
        }
    }
}

extension Process {
    /// waitUntilExit without running the caller's run loop: inside recorded live work other app work must not
    /// run (it would be taken for part of that work and go unrecorded).
    func wait() {
        while isRunning { usleep(1_000) }
    }


}
#endif
