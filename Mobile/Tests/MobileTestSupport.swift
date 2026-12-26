import DispatchCore
import DispatchWire
import Foundation
import UIKit
import XCTest
@testable import DispatchMobile

/// What the shared Mac test files ask of `System` and `TestSupport` (DispatchTests/TestSupport.swift, AppKit only),
/// answered for the simulator.
extension System {
    /// The checkout the tests were built from: the simulator reads the Mac's file system, so fixtures load in place.
    static let checkout = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent()
}

@MainActor
enum TestSupport {
    /// The host sessions the running case made: a session goes on by itself (reconnects, samples its host's stats,
    /// follows its multiplexer), so one left connected would call the next case's helper. Every HostSessions a test makes
    /// goes through `owned`; the case's teardown (DispatchMobileTestObserver) ends them all (`end`).
    private static var fixtures: [String] = []
    private static var made: [HostSessions] = []
    private static var hosts: [(AppHelper.Host, String)] = []
    private static var shells: [ShellSessions] = []
    private static var trees: [(AppHelper.Objects.Key, UInt64)] = []

    private static var started: [(pane: UInt16, route: UInt64)] = []
    private static var chats: [MobileChatSession] = []
    nonisolated(unsafe) private static var kept: [String: Set<String>] = [:]

    /// Keep scripted UI vectors, but lend them a real route owned until all case consumers finish.
    static func linked(_ driver: any HostSessionDriver = ScriptedHostSessionDriver(),
                       hosts: [HostRecord]) async throws -> any HostSessionDriver {
        var routes: [UUID: UInt64] = [:]
        for host in hosts { routes[host.id] = try await open(client: AppReplay.identity(kind: "test.host." + host.name, value: host.id)).route }
        return LinkedDriver(base: driver, routes: routes)
    }

    static func world() async throws -> LinkedHelperTests.World {
        let world = try await AppReplay.call("test.linked", AppReplay.Nothing()) { () -> LinkedHelperTests.World? in
            guard let path = ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"] else { return nil }
            let live = try JSONDecoder().decode(LinkedHelperTests.Live.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
            // Only public fixture aliases enter the journal; source checkout/container/key paths stay inside live I/O.
            let root = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_TEST_ROOT"])
            let folder = URL(fileURLWithPath: root).appendingPathComponent("ios").appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            do {
                let resources = try XCTUnwrap(Bundle.main.resourceURL).appendingPathComponent("helper").path
                for (name, target) in [("identity", live.keyFile), ("helper", resources), ("executable", try XCTUnwrap(Bundle.main.executableURL).path)] {
                    try FileManager.default.createSymbolicLink(atPath: folder.appendingPathComponent(name).path, withDestinationPath: target)
                }
                let projected = LinkedHelperTests.Live(host: live.host, port: live.port, user: live.user, hostKey: live.hostKey,
                                                       keyFile: folder.appendingPathComponent("identity").path, uid: live.uid)
                return .init(live: projected, known: folder.appendingPathComponent("known").path,
                             resources: folder.appendingPathComponent("helper").path)
            } catch {
                try FileManager.default.removeItem(at: folder)
                throw error
            }
        }
        return try XCTUnwrap(world, "A real-route case requires TEST_RUNNER_DISPATCH_LIVE_FIXTURE")
    }

    /// What a test's own connection may do unless it says otherwise: the app's grant without saving files. The recordings
    /// name the grant they were made with, so only the cases that save ask for all of it.
    nonisolated static let reading = HelperGrant.capabilities.filter { $0 != Api.PermissionCapabilityNames.fileWrite }

    static func open(client: UUID? = nil, capabilities: [String] = TestSupport.reading) async throws -> AppHelper.Host {
        let world = try await Self.world()
        let live = world.live
        _ = try await AppReplay.call("test.known.write", world.known) {
            try "[\(live.host)]:\(live.port) \(live.hostKey)\n".write(toFile: world.known, atomically: true, encoding: .utf8)
            return AppReplay.Nothing()
        }
        do {
            let host = try await AppHelper.shared.open(.init(destination: live.host, transport: world.transport, payload: world.payload,
                                                           permission: .init(capabilities: capabilities), scope: world.scope,
                                                           client: (client ?? System.uuid()).uuidString))
            hosts.append((host, world.known))
            return host
        } catch {
            do { try await remove(world.known) } catch { AppReplay.fail(error) }
            throw error
        }
    }

    static func close(_ host: AppHelper.Host) async throws {
        await AppReplay.drain(final: false)
        try await AppHelper.shared.close(host)
    }

    private static func remove(_ path: String) async throws {
        _ = try await AppReplay.call("test.known.remove", path) {
            try FileManager.default.removeItem(at: URL(fileURLWithPath: path).deletingLastPathComponent())
            return AppReplay.Nothing()
        }
    }

    static func shell() async throws -> ShellSessions {
        let host = try await open()
        let backends = try await Mux.backends(route: host.route)
        let native = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        let object = try await Mux.tree(native.id, route: host.route) { _ in }
        trees.append((object, host.route))
        let result = ShellFixtures.sessions(opener: RouteShellOpener(route: host.route, backend: native.id))
        shells.append(result)
        return result
    }

    struct Terminal {
        let feed: MobilePaneFeed
        let root: String
        let initial: Data
        let start: Int

        func input() async throws -> Data {
            try await AppReplay.call("test.terminal.input", root) {
                try Data(contentsOf: URL(fileURLWithPath: root + "/input"))
            }
        }

        func output(_ bytes: Data) async throws {
            _ = try await AppReplay.call("test.terminal.output", [root, bytes.base64EncodedString()]) {
                let file = try FileHandle(forWritingTo: URL(fileURLWithPath: root + "/output"))
                defer { try? file.close() }
                try file.seekToEnd()
                try file.write(contentsOf: bytes)
                return AppReplay.Nothing()
            }
        }

        var sizes: [TerminalFeedSize] {
            var result: [TerminalFeedSize] = []
            var width = 0, height = 0
            for ask in AppHelper.asked.withLock({ Array($0.dropFirst(start)) }) {
                switch ask.command {
                case .mux(.resize(let size)):
                    result.append(TerminalFeedSize(columns: Int(size.cols), rows: Int(size.rows), cellWidth: width, cellHeight: height))
                case .pty(.settings(let settings)):
                    width = Int(settings.cellWidth); height = Int(settings.cellHeight)
                    if !result.isEmpty {
                        result[result.count - 1].cellWidth = width
                        result[result.count - 1].cellHeight = height
                    }
                default: break
                }
            }
            return result
        }
    }

    /// A real terminal program: raw stdin is saved verbatim, and appended output is written to its pty.
    static func fixtureTerminal(_ output: Data = Data(), route: UInt64? = nil, exitWithProgram: Bool = false) async throws -> Terminal {
        let root = try await work() + "/terminal-" + System.uuid(for: "", #fileID, exitWithProgram ? #function : "fixtureTerminal(_:route:)").uuidString
        let program = """
        import os, pathlib, select, sys, tty
        root = pathlib.Path(sys.argv[1])
        tty.setraw(0)
        (root / 'ready').touch()
        with (root / 'input').open('ab', buffering=0) as incoming, (root / 'output').open('rb', buffering=0) as outgoing:
            while not (root / 'exit').exists():
                output = outgoing.read()
                if output:
                    os.write(1, output)
                if select.select([0], [], [], 0.01)[0]:
                    data = os.read(0, 4096)
                    if not data:
                        break
                    incoming.write(data)
        """
        _ = try await AppReplay.call("test.terminal.create", root) {
            try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
            try program.write(toFile: root + "/program.py", atomically: true, encoding: .utf8)
            for name in ["input", "output"] { try Data().write(to: URL(fileURLWithPath: root + "/" + name)) }
            return AppReplay.Nothing()
        }
        temporary(root)
        let connection = if let route { route } else { try await open().route }
        let backends = try await Mux.backends(route: connection)
        let native = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        let pane = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: native.id), route: connection).pane
        started.append((pane, connection))
        let feed = MobilePaneFeed(route: connection, terminal: UInt64(pane))
        _ = feed.attach(TerminalFeedSize(columns: 80, rows: 24))
        feed.send(Data("\(exitWithProgram ? "exec " : "")python3 '\(root)/program.py' '\(root)'\n".utf8))
        try await eventually {
            try await AppReplay.call("test.terminal.ready", root) { FileManager.default.fileExists(atPath: root + "/ready") }
        }
        feed.detach()
        await AppReplay.drain(final: false)
        return Terminal(feed: feed, root: root, initial: output, start: AppHelper.asked.withLock { $0.count })
    }

    /// The login's work folder on the fixture's host (scripts/mobile-live-fixture.py start): the files the cases share.
    /// Its own app I/O operation, beside the world's, so recordings made before it still replay.
    static func work() async throws -> String {
        try await AppReplay.call("test.fixture.work", AppReplay.Nothing()) { () -> String in
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"],
                                     "A real-route case requires TEST_RUNNER_DISPATCH_LIVE_FIXTURE")
            struct Live: Decodable { let work: String }
            return try JSONDecoder().decode(Live.self, from: Data(contentsOf: URL(fileURLWithPath: path))).work
        }
    }

    /// A Claude Code conversation on the fixture's host, Claude Code against the fixture's local Messages API
    /// (scripts/claude_fixture.py: a prompt is answered "Local Claude fixture reply: <prompt>"; one that says "tool" asks
    /// to run a command, one that says "question" asks questions): `claude` with `prompt` in a new shell of the host's
    /// own backend, in the work folder, once the chat list names it. The shell and the conversation's files go at the
    /// case's end.
    static func claude(_ prompt: String, route: UInt64, mux: Api.MuxKind = .native) async throws -> Api.ChatRow {
        let work = try await work()
        // What the agent writes: its transcript, and files its commands make in the work folder.
        try await keep(URL(fileURLWithPath: work).deletingLastPathComponent().appendingPathComponent(".claude/projects").path)
        try await keep(work)
        let pane = try await shell(in: work, route: route, mux: mux)
        let feed = MobilePaneFeed(route: route, terminal: UInt64(pane))
        _ = feed.attach(TerminalFeedSize(columns: 100, rows: 30))
        defer { feed.detach() }
        let quoted = "'" + prompt.replacingOccurrences(of: "'", with: "'\\''") + "'"
        feed.send(Data("cd '\(work)' && claude \(quoted)\n".utf8))
        var row: Api.ChatRow?
        try await eventually(timeout: .seconds(60), diagnostic: "no conversation in pane \(pane)") {
            row = try await MobileParts.chats(route).first { $0.terminal == pane }
            return row != nil
        }
        return try XCTUnwrap(row)
    }

    /// A new shell of `mux` on `route` for an agent started in `work`; it goes at the case's end.
    private static func shell(in work: String, route: UInt64, mux: Api.MuxKind) async throws -> UInt16 {
        let backend: UInt16
        if mux == .native {
            let backends = try await Mux.backends(route: route)
            backend = try XCTUnwrap(backends.backends.first { $0.kind == .native }).id
        } else {
            // Upstream's Spaces/Agents fixtures have an external topology. Attach the real fixture server;
            // the phone's external-only follower must not be changed to show a helper-owned native pane.
            backend = try await AppHelper.call(Api.Commands.MuxFind.self, .init(kind: mux, key: ""), route: route).id
        }
        let pane = try await AppHelper.call(Api.Commands.MuxCreate.self, .init(parent: backend, directory: mux == .native ? nil : Array(work.utf8)), route: route).pane
        started.append((pane, route))
        return pane
    }

    /// Codex on the same real route (in a shell of `mux`, as `claude`), after `codex-fixture start` enabled its private
    /// Responses endpoint.
    static func codex(_ prompt: String, route: UInt64, model: String? = nil, mux: Api.MuxKind = .native) async throws -> Api.ChatRow {
        let work = try await work()
        try await keep(work)
        let pane = try await shell(in: work, route: route, mux: mux)
        let feed = MobilePaneFeed(route: route, terminal: UInt64(pane))
        let events = feed.attach(TerminalFeedSize(columns: 100, rows: 30))
        // A multiplexer's pane streams its screen while shown (a hidden one is not drawn for this client).
        if mux != .native { feed.show(true) }
        var screen = ""
        let reading = Task { @MainActor in
            for await event in events {
                if case .state(let state) = event {
                    screen = state.lines.map { String(decoding: $0.text, as: UTF8.self) }.joined(separator: "\n")
                }
            }
        }
        defer { reading.cancel(); feed.detach() }
        let quoted = "'" + prompt.replacingOccurrences(of: "'", with: "'\\''") + "'"
        let selection = model.map { " --model '" + $0.replacingOccurrences(of: "'", with: "'\\''") + "'" } ?? ""
        feed.send(Data("cd '\(work)' && codex --no-alt-screen\(selection) \(quoted)\n".utf8))
        var row: Api.ChatRow?
        var reviewOpened = false, trusted = false, closeSent = false
        do {
            try await eventually(timeout: .seconds(60), diagnostic: "no Codex conversation in pane \(pane); its screen:\n\(screen.suffix(1200))") {
                // The shipping launcher installed its real hooks. Accept Codex's native
                // review through the terminal, as scripts/codex_pty.py does.
                if !trusted && !reviewOpened && screen.contains("Hooks need review") && screen.contains("Review hooks") {
                    // The native hook chooser paints before accepting input (codex_pty.py trust_fixture_hooks).
                    try await Task.sleep(for: .milliseconds(250))
                    try await feed.sendConfirmed(Data("\r".utf8)); reviewOpened = true
                } else if reviewOpened && !trusted && screen.contains("t trust all") {
                    try await Task.sleep(for: .milliseconds(150))
                    try await feed.sendConfirmed(Data("t".utf8)); trusted = true
                } else if trusted && !closeSent && (screen.contains("Press enter to view hooks") || screen.contains("enter details")) {
                    try await feed.sendConfirmed(Data("\u{1B}".utf8)); closeSent = true
                }
                // Discovery names the process before Codex presents its hook review. Keep this consumer alive until
                // the native review has accepted our choice and its main screen has replaced the review.
                let reviewVisible = ["Hooks need review", "Review hooks", "t trust all", "esc close",
                                     "Press enter to view hooks", "enter details"].contains { screen.contains($0) }
                let statusVisible = screen.split(separator: "\n").contains { $0.contains(" · ") && $0.contains(work) }
                guard trusted && statusVisible && !reviewVisible else { return false }
                // The list is asked only once the screen is ready: how often the screen was polled before then is
                // timing, and a list request the recording lacks gets no state in a replay (the case hung).
                row = try await MobileParts.chats(route).first { $0.terminal == pane }
                return row != nil
            }
        } catch {
            if mux != .native { XCTFail("tmux:\n\(await tmuxScreens())") }
            throw error
        }
        return try XCTUnwrap(row)
    }

    /// A marker for a prompt the fixture's Messages API holds until `release` (scripts/fixture_barriers.py): the agent
    /// stays busy with it meanwhile. Put first in the prompt.
    static func barrier() -> String { "FIXTURE_BARRIER_" + System.uuid().uuidString.replacingOccurrences(of: "-", with: "").lowercased() }

    /// Waits until the Messages API holds the prompt of `barrier` (its `accepted.json`): the agent's request is out.
    static func held(_ barrier: String) async throws {
        let folder = try await agent() + "/barriers/" + barrier.dropFirst("FIXTURE_BARRIER_".count)
        _ = try await AppReplay.call("test.fixture.held", folder) { () -> AppReplay.Nothing in
            let deadline = ContinuousClock.now + .seconds(30)
            while !FileManager.default.fileExists(atPath: folder + "/accepted.json") {
                guard ContinuousClock.now < deadline else { throw HelperFailure(code: "fixture", message: "\(folder) was never held") }
                try await Task.sleep(for: .milliseconds(50))
            }
            return AppReplay.Nothing()
        }
    }

    /// Lets the held prompt of `barrier` be answered (`held` first: a release written before would make the marker a
    /// used one). A request the agent gave up (Stop) takes the release as nothing.
    static func release(_ barrier: String) async throws {
        try await held(barrier)
        let folder = try await agent() + "/barriers/" + barrier.dropFirst("FIXTURE_BARRIER_".count)
        _ = try await AppReplay.call("test.fixture.release", folder) { () -> AppReplay.Nothing in
            try Data().write(to: URL(fileURLWithPath: folder + "/release"))
            return AppReplay.Nothing()
        }
    }

    /// Types `text` into `pane` on `route`, as the user does in its Terminal.
    static func type(_ text: String, pane: UInt16, route: UInt64) async throws {
        let feed = MobilePaneFeed(route: route, terminal: UInt64(pane))
        var events = feed.attach(TerminalFeedSize(columns: 100, rows: 30)).makeAsyncIterator()
        for _ in 0..<1000 { if case .attached? = await events.next() { break } }
        feed.send(Data(text.utf8))
        try await Task.sleep(for: .milliseconds(200))
        feed.detach()
    }

    /// `session` opened on `row`'s conversation over `route`, its history read; it ends with the case.
    @discardableResult
    static func open(_ session: MobileChatSession, _ row: Api.ChatRow, route: UInt64) async throws -> MobileChatSession {
        chats.append(session)
        session.update(link: .connected, route: route)
        session.update(terminal: row.terminal.map(UInt64.init), chat: row.chat)
        try await eventually(timeout: .seconds(30), diagnostic: "phase \(session.phase)") { session.phase == .verified && !session.loadingHistory }
        return session
    }

    /// Files made in the host's `folder` (and below) during the case go at its end.
    static func keep(_ folder: String) async throws {
        guard kept[folder] == nil else { return }
        kept[folder] = []
        _ = try await AppReplay.call("test.host.files", folder) { () -> AppReplay.Nothing in
            kept[folder] = files(folder)
            return AppReplay.Nothing()
        }
    }

    /// The paths below `folder`, relative, folders with a trailing '/'.
    private nonisolated static func files(_ folder: String) -> Set<String> {
        let manager = FileManager.default
        return Set((manager.enumerator(atPath: folder)?.allObjects as? [String] ?? []).map { path in
            var directory: ObjCBool = false
            return manager.fileExists(atPath: folder + "/" + path, isDirectory: &directory) && directory.boolValue ? path + "/" : path
        })
    }

    /// The local Messages API's fixture state; keep it out of the existing world's encoded shape.
    static func agent() async throws -> String {
        try await AppReplay.call("test.fixture.agent", AppReplay.Nothing()) {
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
            struct Live: Decodable { let claudeState: String }
            return try JSONDecoder().decode(Live.self, from: Data(contentsOf: URL(fileURLWithPath: path))).claudeState
        }
    }

    /// Preserve each record's identity and switches, with a real fixture key or password login.
    static func fixtureSessions(_ records: [HostRecord], trusted: Bool = true, active: Bool = false,
                                password: Bool = false) async throws -> HostSessions {
        let live = try await world().live
        let keys = KeyStore(url: nil, vault: MemoryVault(), keyProtection: .none, secureEnclaveAvailable: false)
        struct Login: Codable { let port: UInt16, user: String, password: String, hostKey: String }
        let login: Login? = if password {
            try await AppReplay.call("test.fixture.password", AppReplay.Nothing()) {
                let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
                struct Profile: Decodable { let password: Login }
                return try JSONDecoder().decode(Profile.self, from: Data(contentsOf: URL(fileURLWithPath: path))).password
            }
        } else { nil }
        let auth: HostRecord.Auth
        if login != nil { auth = .password }
        else {
            let file = try await AppReplay.call("test.fixture.key", live.keyFile) { try Data(contentsOf: URL(fileURLWithPath: live.keyFile)) }
            let key = try await keys.importKey(file, label: "fixture")
            auth = .key(key.id)
        }
        let known = KnownHostStore(url: nil)
        if trusted {
            let words = (login?.hostKey ?? live.hostKey).split(separator: " ")
            known.trust(host: live.host, port: Int(login?.port ?? live.port), algorithm: String(words[0]),
                        key: try XCTUnwrap(Data(base64Encoded: String(words[1]))))
            try await known.hydrate(host: live.host, port: Int(login?.port ?? live.port))
        }
        let hosts = records.map { record in
            var record = record
            (record.address, record.port, record.user, record.auth) = (live.host, Int(login?.port ?? live.port), login?.user ?? live.user, auth)
            return record
        }
        if let login { for host in hosts { try keys.setPassword(login.password, for: host.id) } }
        return owned(HostSessions(store: HostStore(url: nil, hosts: hosts), keys: keys, knownHosts: known,
                                  driver: MobileHostSessionDriver(), active: active))
    }

    /// The fixture's public host key as known_hosts names it.
    static func fixtureHostKey() async throws -> (algorithm: String, key: Data) {
        let words = try await world().live.hostKey.split(separator: " ")
        return (String(words[0]), try XCTUnwrap(Data(base64Encoded: String(words[1]))))
    }

    static func owned(_ sessions: HostSessions) -> HostSessions {
        made.append(sessions)
        return sessions
    }

    /// Fixture directories created by a case are removed after its helper routes have closed.
    static func temporary(_ path: String) {
        if !fixtures.contains(path) { fixtures.append(path) }
    }

    /// Upstream's raw transcript and process-owned status through a private, paused Claude.
    static func thread(_ conversation: String, _ action: String) async throws {
        let request = ["session": conversation, "action": action]
        let text = String(decoding: try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys]), as: UTF8.self)
        try await ask("chat-thread", text: text)
    }

    /// The fixture's tmux panes as text (a failing case's diagnostic: what the agent's pane shows).
    static func tmuxScreens() async -> String {
        do {
            try await ask("tmux-screens")
            return try await AppReplay.call("test.fixture.tmux-screens", AppReplay.Nothing()) {
                let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
                return try String(contentsOf: URL(fileURLWithPath: path).deletingLastPathComponent().appendingPathComponent("tmux-screens.txt"), encoding: .utf8)
            }
        } catch { return "no tmux screens: \(error)" }
    }

    /// The fixture host's UDP helpers now (pids), as the runner lists them.
    static func udpHelpers() async throws -> Set<Int32> {
        try await ask("fixture-helper", text: "list")
        return try await AppReplay.call("test.fixture.udp-helpers", AppReplay.Nothing()) {
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"])
            let text = try String(contentsOf: URL(fileURLWithPath: path).deletingLastPathComponent().appendingPathComponent("udp-helpers.txt"), encoding: .utf8)
            return Set(text.split(separator: " ").compactMap { Int32($0) })
        }
    }

    static func ask(_ command: String, text: String = "") async throws {
        struct Ask: Codable { let command: String, text: String }
        _ = try await AppReplay.call("test.fixture.ask", Ask(command: command, text: text)) { () -> AppReplay.Nothing in
            let path = try XCTUnwrap(ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"],
                                     "A real-route case requires TEST_RUNNER_DISPATCH_LIVE_FIXTURE")
            let requests = URL(fileURLWithPath: path).deletingLastPathComponent().appendingPathComponent("requests")
            // <n>-<command>: the loop takes the command after the first dash.
            let name = "\(System.uuid().uuidString.replacingOccurrences(of: "-", with: ""))-\(command)"
            // Written under a name the loop skips, then renamed: it never reads a request half written.
            try Data(text.utf8).write(to: requests.appendingPathComponent("." + name))
            try FileManager.default.moveItem(at: requests.appendingPathComponent("." + name), to: requests.appendingPathComponent(name))
            let done = requests.appendingPathComponent(name + ".done")
            let deadline = ContinuousClock.now + .seconds(15)
            while true {
                if let failure = try? String(contentsOf: done, encoding: .utf8) {
                    guard failure.isEmpty else { throw HelperFailure(code: "fixture", message: failure) }
                    return AppReplay.Nothing()
                }
                guard ContinuousClock.now < deadline else { throw HelperFailure(code: "fixture", message: "\(command) did not finish in 15 s") }
                try await Task.sleep(for: .milliseconds(50))
            }
        }
    }

    /// The case's sessions disconnect, as the app's in the background (also one a test connected while its registry was
    /// inactive): nothing of them calls a helper after its case.
    static func end() async {
        let sessions = made
        made = []
        let closing = sessions.flatMap { sessions in
            sessions.setActive(false)
            return sessions.all.map { $0.disconnect() }
        }
        for task in closing { await task.value }
        for chat in chats { chat.update(link: .disconnected, route: nil) }
        chats = []
        ChatLink.resetShared()
        for (pane, route) in started { _ = try? await AppHelper.call(Api.Commands.MuxKill.self, .init(node: pane), route: route) }
        if !started.isEmpty {
            do {
                try await ask("wait-agents")

            } catch { AppReplay.fail(error) }
        }
        started = []
        for shell in shells { shell.closeAll() }
        shells = []
        let backends = trees
        trees = []
        for (object, route) in backends { Mux.close(object, route: route) }
        // Producers are joined above; their admitted releases finish before the route they use closes.
        await AppReplay.drain(final: false)
        let folders = kept
        kept = [:]
        for (folder, before) in folders.sorted(by: { $0.key < $1.key }) {
            do {
                _ = try await AppReplay.call("test.host.clean", folder) { () -> AppReplay.Nothing in
                    let made = files(folder).subtracting(before)
                    // The case's agent transcripts outlive it in the fixture root, which a failing run keeps (test/ios.py).
                    if folder.hasSuffix("/.claude/projects"), let live = ProcessInfo.processInfo.environment["DISPATCH_LIVE_FIXTURE"] {
                        let transcripts = URL(fileURLWithPath: live).deletingLastPathComponent().appendingPathComponent("transcripts")
                        for path in made where path.hasSuffix(".jsonl") {
                            let target = transcripts.appendingPathComponent(path)
                            try? FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
                            try? FileManager.default.removeItem(at: target)
                            try? FileManager.default.copyItem(atPath: folder + "/" + path, toPath: target.path)
                        }
                    }
                    // Deepest first: a made folder is empty by the time it goes.
                    for path in made.sorted(by: >) {
                        try FileManager.default.removeItem(atPath: folder + "/" + path)
                    }
                    return AppReplay.Nothing()
                }
            } catch { AppReplay.fail(error) }
        }
        let opened = hosts
        hosts = []
        for (host, known) in opened {
            do { try await close(host) } catch { AppReplay.fail(error) }
            do { try await remove(known) } catch { AppReplay.fail(error) }
        }
        let paths = fixtures
        fixtures = []
        for path in paths {
            do {
                _ = try await AppReplay.call("test.fixture.remove", path) {
                    try FileManager.default.removeItem(atPath: path)
                    return AppReplay.Nothing()
                }
            } catch { AppReplay.fail(error) }
        }
    }

    /// The real Claude menu temporarily refuses a valid prompt, without typing any of it.
    static func openModelMenu(_ chat: MobileChatSession, pane: UInt16, route: UInt64) async throws {
        try await type("/model\r", pane: pane, route: route)
        // The helper first treats the dialog as working, then publishes its attention and offers the prompt route.
        try await eventually { chat.attention != nil && chat.route(steer: false) == .prompt }
    }

    /// Polls `condition` until it holds or `timeout` passes (the Mac's TestSupport.eventually without its timing log).
    static func eventually(timeout: Duration = .seconds(5), interval: Duration = .milliseconds(25),
                           file: StaticString = #filePath, line: UInt = #line,
                           diagnostic: @autoclosure () -> String = "Condition timed out",
                           _ condition: @MainActor () async throws -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: timeout)
        let place = URL(fileURLWithPath: "\(file)").lastPathComponent + ":\(line)"
        let owner = System.polling ? nil : AppReplay.check(place)
        if AppReplay.controlled { try await AppReplay.open(owner, name: place) }
        defer { AppReplay.checked(owner) }
        func check() async throws -> Bool {
            try await System.$polling.withValue(owner != nil || System.polling) {
                try await AppReplay.evaluate(owner, name: place, condition)
            }
        }
        // The condition holds twice in a row: what the app had already read was handled in between. The test goes on
        // there: a step, so replay gives nothing the recording got after it before the test got here.
        while true {
            AppReplay.checking(owner, name: place)
            if try await check() {
                if owner != nil { await AppReplay.settle() }
                if try await check() {
                    guard !System.polling else { return }
                    AppReplay.succeeded(owner)
                    return try await AppReplay.step(place, check: owner)
                }
            }
            if let failure = AppReplay.failed {
                // A failed replay ends the wait before its timeout: the diagnostic still says what the test saw.
                print("Fixture wait \(place) ended by the replay: \(diagnostic())")
                throw failure
            }
            if AppReplay.controlled { try await AppReplay.advance(owner, name: place) }
            guard ContinuousClock.now < deadline else { break }
            try await Task.sleep(for: interval)
        }
        // XCTest's unwrap error stops the test without adding a second, unrelated "unexpected error" at the caller's line.
        let satisfied: Bool? = nil
        _ = try XCTUnwrap(satisfied, diagnostic(), file: file, line: line)
    }

    /// The test host's window scene. Right after a fresh install the host may not have connected its scene when the
    /// first test runs, so this waits for it (up to 10 s) instead of failing that test.
    static func windowScene() -> UIWindowScene? {
        let deadline = Date().addingTimeInterval(10)
        while true {
            if let scene = connectedScene { return scene }
            guard Date() < deadline else { return nil }
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
    }

    static func windowScene() async -> UIWindowScene? {
        let deadline = ContinuousClock.now + .seconds(10)
        while true {
            if let scene = connectedScene { return scene }
            guard ContinuousClock.now < deadline else { return nil }
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    private static var connectedScene: UIWindowScene? {
        UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    }
}

/// The scripted model remains the UI input; every protocol consumer gets an actual helper-owned SSH route.
private struct LinkedDriver: HostSessionDriver {
    let base: any HostSessionDriver
    let routes: [UUID: UInt64]
    func run(_ host: HostRecord, context: HostSessionContext) throws -> HostSessionRun {
        let route = try XCTUnwrap(routes[host.id], "The fixture did not establish this host's route")
        let admitted = try AppReplay.request()
        let run: HostSessionRun
        do { run = try base.run(host, context: context) }
        catch { AppReplay.complete(admitted); throw error }
        let (events, output) = AsyncStream<HostSessionEvent>.makeStream()
        let task = Task {
            defer { AppReplay.complete(admitted); output.finish() }
            for await event in run.events {
                if Task.isCancelled { break }
                switch event {
                case .ready(_, let machine, let backends, let topology):
                    output.yield(.ready(route: route, machine: machine, backends: backends, topology: topology))
                default: output.yield(event)
                }
            }
            run.task.cancel()
            await run.task.value
        }
        output.onTermination = { _ in task.cancel() }
        return .init(events: events, task: task)
    }
}

extension TestSupport {
    /// The iOS fixture records arguments and then execs real Git; reads are app replay inputs.
    static func gitCalls() async throws -> [[String]] {
        let path = URL(fileURLWithPath: try await work()).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("git-commands.jsonl").path
        let calls: [[String]] = try await AppReplay.call("test.git.calls", path) {
            try String(contentsOfFile: path, encoding: .utf8).split(separator: "\n").map {
                try JSONDecoder().decode([String].self, from: Data($0.utf8))
            }
        }
        // Upstream observed requested arguments, before the helper adds its execution policy.
        return calls.map { arguments in
            var index = 0
            while index < arguments.count {
                if arguments[index] == "-c" || arguments[index] == "-C" { index += 2 }
                else if arguments[index] == "--no-pager" { index += 1 }
                else { break }
            }
            return arguments.dropFirst(index).filter {
                !["--no-ext-diff", "--no-textconv", "--ignore-submodules=dirty"].contains($0)
            }
        }
    }
}

@MainActor
extension TestSupport {
    /// Preferences used by one fixture, without reading a previous case's standard defaults.
    static func defaults() -> UserDefaults {
        let name = "mobile-fixture-" + UUID().uuidString
        defaultsSuites.append(name)
        return UserDefaults(suiteName: name)!
    }

    private static var defaultsSuites: [String] = []
    /// A case gets fresh UI preferences and model state; its teardown returns the process to what it owned before it.
    static func isolate() {
        let keys = [TerminalController.fontSizeKey, TerminalController.keysShownKey, CodeFontSize.key, MobileAppearance.key]
        let defaults = Dictionary(uniqueKeysWithValues: keys.map { ($0, UserDefaults.standard.object(forKey: $0)) })
        let colors = HostColorStore.shared
        let choices = colors.choices, automatic = colors.automatic, vision = colors.vision
        let persist = colors.persist
        let open = NotificationRoute.shared.open
        restoreCase = {
            ChatAttachmentThumbnails.shared.removeAll()
            UIPasteboard.general.items = []
            for (key, value) in defaults {
                if let value { UserDefaults.standard.set(value, forKey: key) } else { UserDefaults.standard.removeObject(forKey: key) }
            }
            colors.choices = choices; colors.automatic = automatic; colors.vision = vision; colors.persist = persist
            NotificationRoute.shared.open = { _ in }
            NotificationRoute.shared.open = open
        }
        ChatAttachmentThumbnails.shared.removeAll()
        UIPasteboard.general.items = []
        for key in keys { UserDefaults.standard.removeObject(forKey: key) }
        colors.choices = [:]; colors.automatic = [:]; colors.vision = .typical; colors.persist = { _ in }
        NotificationRoute.shared.open = { _ in }
        NotificationRoute.shared.open = nil
    }

    private static var restoreCase: (() -> Void)?

    /// The helper still reads real Git/files; only its cache belongs to this fixture.
    static func workingTreeReader(_ route: UInt64, memory: WorkingTreeMemory = WorkingTreeMemory()) -> WorkingTreeReader {
        let git = WorkingTreeHelperGit(source: HelperMobileFilesSource(route: route, host: "the host"), memory: memory)
        return WorkingTreeReader(status: { try await git.status($0) }, diff: { try await git.diff($0, $1) },
                               text: { try await git.text($0) }, forget: { git.memory.forget(git.key($0)) })
    }

    static func restoreCaseInputs() {
        for name in defaultsSuites { UserDefaults.standard.removePersistentDomain(forName: name) }
        defaultsSuites = []
        restoreCase?()
        restoreCase = nil
    }

}

extension TestSupport.Terminal {
    /// End the real raw-PTY program normally; its process exit reaches the feed.
    func exit() async throws {
        _ = try await AppReplay.call("test.terminal.exit", root) {
            try Data().write(to: URL(fileURLWithPath: root + "/exit"))
            return AppReplay.Nothing()
        }
    }
}

extension TestSupport {
    static func exitingTerminal(status: Int) async throws -> MobilePaneFeed {
        let route = try await open().route
        let backends = try await Mux.backends(route: route)
        let native = try XCTUnwrap(backends.backends.first { $0.kind == .native })
        let pane = try await AppHelper.call(Api.Commands.MuxCreate.self,
            .init(parent: native.id, command: "printf bye; exit " + String(status), wait: true, detached: true), route: route).pane
        started.append((pane, route))
        return MobilePaneFeed(route: route, terminal: UInt64(pane))
    }
}
