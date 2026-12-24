import AppKit
import DispatchCore
import XCTest
@testable import DispatchApp

/// The test host is the app itself: what its stores and agent setups write (Dispatch's own files,
/// the hooks that Codex, Claude and Pi load) must stay away from the user's files while testing.
@MainActor
final class AppFilesTests: RecordedCase {
    func testTerminalChildrenLiveInTheTestHome() async throws {
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let output = directory.appendingPathComponent("home.json")
        let probe = #"import json, os, sys; seen = {k: v for k, v in os.environ.items() if k in ['HOME', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR', 'PI_CODING_AGENT_DIR', 'ZDOTDIR', 'GHOSTTY_ZSH_ZDOTDIR']}; seen['argv0'] = sys.argv[2]; f = open(sys.argv[1] + '.part', 'w'); json.dump(seen, f); f.close(); os.rename(sys.argv[1] + '.part', sys.argv[1])"#
        let script = ["/usr/bin/python3", "-c", probe, output.path].map(ShellQuoting.quote).joined(separator: " ") + " \"$0\""
        let command = "/bin/zsh -c " + ShellQuoting.quote(script)
        let runtime = TerminalRuntime.shared
        let restore = TestSupport.preserveRuntime(), chat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: false)
        defer { AppReplay.retire { runtime.chat = chat; restore() } }
        runtime.start(preferences: Preferences())
        runtime.chat.stop()
        do {
            XCTAssertNil(runtime.error)
            let terminal = TerminalView(id: System.uuid(), directory: directory.path, launchCommand: command, presentation: .standalone)
            let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = terminal
            window.makeKeyAndOrderFront(nil)
            defer { terminal.destroy(); window.orderOut(nil); window.contentView = nil; window.close() }
            try await TestSupport.eventually { await System.exists(output) }
            let seen = try JSONDecoder().decode([String: String].self, from: await System.read(output))
            XCTAssertEqual(seen, ["HOME": System.home.path, "argv0": "-/bin/zsh", "ZDOTDIR": "/var/empty"])
        } catch { await AppReplay.retire { await runtime.stop().value }; throw error }
        await AppReplay.retire { await runtime.stop().value }
    }

    /// A pane started with no command (a new tab's login shell) lives in the test home too, and is no login of the
    /// account's: no login(1), so no "Last login" line naming this Mac and no update to the account's login records.
    func testLoginShellPanesLiveInTheTestHomeWithoutALogin() async throws {
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let output = directory.appendingPathComponent("home.json")
        let names = ["HOME", "ZDOTDIR", "HISTFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
                     "CODEX_HOME", "CLAUDE_CONFIG_DIR", "PI_CODING_AGENT_DIR"]
        let probe = "import json, os, sys; seen = {k: os.environ.get(k, '') for k in " + "[" + names.map { "'\($0)'" }.joined(separator: ", ")
            + "]}; seen['cwd'] = os.getcwd(); seen['tilde'] = os.path.expanduser('~'); f = open(sys.argv[1] + '.part', 'w'); json.dump(seen, f); f.close(); os.rename(sys.argv[1] + '.part', sys.argv[1])"
        let runtime = TerminalRuntime.shared
        let restore = TestSupport.preserveRuntime(), chat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: false)
        defer { AppReplay.retire { runtime.chat = chat; restore() } }
        runtime.start(preferences: Preferences())
        runtime.chat.stop()
        do {
            XCTAssertNil(runtime.error)
            let terminal = TerminalView(id: System.uuid(), directory: directory.path, presentation: .standalone)
            let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 800, height: 600), styleMask: [.titled], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = terminal
            window.makeKeyAndOrderFront(nil)
            defer { terminal.destroy(); window.orderOut(nil); window.contentView = nil; window.close() }
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                !TerminalTestSupport.screen(terminal: terminal).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            }
            TerminalTestSupport.send(["/usr/bin/python3", "-c", probe, output.path].map(ShellQuoting.quote).joined(separator: " "), to: terminal)
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: TerminalTestSupport.screen(terminal: terminal)) { await System.exists(output) }
            let seen = try JSONDecoder().decode([String: String].self, from: await System.read(output))
            let home = System.home.path, account = System.resolve(System.machine.home).path
            XCTAssertEqual(seen["HOME"], home)
            XCTAssertEqual(seen["tilde"], home)
            for name in names + ["cwd"] where !(seen[name] ?? "").isEmpty {
                let value = System.resolve(URL(fileURLWithPath: seen[name]!)).path
                XCTAssertFalse(value == account || value.hasPrefix(account + "/"), "\(name) is in the account's home: \(seen[name]!)")
            }
            XCTAssertFalse(TerminalTestSupport.screen(terminal: terminal).contains("Last login"), TerminalTestSupport.screen(terminal: terminal))
        } catch { await AppReplay.retire { await runtime.stop().value }; throw error }
        await AppReplay.retire { await runtime.stop().value }
    }

    func testStoresAndAgentSetupsLeaveTheUserFilesAlone() throws {
        let home = System.machine.home.path, environment = System.inherited
        func agent(_ variable: String, _ path: String) -> String { environment[variable].flatMap { $0.isEmpty ? nil : $0 } ?? home + path }
        let codex = agent("CODEX_HOME", "/.codex"), claude = agent("CLAUDE_CONFIG_DIR", "/.claude"), pi = agent("PI_CODING_AGENT_DIR", "/.pi/agent")
        // What Dispatch writes there: its own files, and in each agent's home what its setups manage.
        let watched = [home + "/Library/Application Support/Dispatch", codex + "/hooks.json", claude + "/settings.json", pi + "/extensions", pi + "/dispatch"]
        // Names with size, modification time and file number: any write shows, no file is read.
        func snapshot() -> [String: String] {
            var files: [String: String] = [:]
            for root in watched {
                let below = FileManager.default.enumerator(atPath: root)?.compactMap { ($0 as? String).map { root + "/" + $0 } } ?? []
                for path in [root] + below {
                    guard let a = try? FileManager.default.attributesOfItem(atPath: path) else { continue }
                    files[path] = "\(a[.size] ?? 0) \((a[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0) \(a[.systemFileNumber] ?? 0)"
                }
            }
            return files
        }
        let before = snapshot()
        // The default stores the tests use: nowhere near the user's files, or nothing runs. Agent hook
        // installation is the helper's (installation.install), checked by its own tests.
        let stores = try XCTUnwrap(AppLocalStores.shared, String(describing: AppLocalStores.openError))
        let drafts = ChatDraftSQLiteStore(store: stores.durable), hosts = HostSessionStore.standard
        let targets = [Home.support.appendingPathComponent("durable.sqlite"), hosts.url]
        let users = targets.map(\.path).filter { path in [home, codex, claude, pi].contains { path == $0 || path.hasPrefix($0 + "/") } }
        XCTAssertEqual(users, [], "the defaults are the user's files")
        guard users.isEmpty else { return }
        let settings = SettingsStore()
        try settings.save(settings.values)
        try drafts.save([:])
        try hosts.save(runtime: TerminalRuntime.shared)
        let after = snapshot()
        XCTAssertEqual(Set(before.keys).union(after.keys).filter { before[$0] != after[$0] }.sorted(), [])
    }

    /// Whatever the app starts while testing (terminals, agents, launchers) lives in the test home.
    func testChildProcessesLiveInTheTestHome() throws {
        func run(_ script: String) throws -> [String] {
            let child = Process(), output = Pipe()
            (child.executableURL, child.arguments, child.standardOutput) = (URL(fileURLWithPath: "/bin/sh"), ["-c", script], output)
            return String(decoding: try TestSupport.live(child).output, as: UTF8.self).components(separatedBy: "\n")
        }
        // Its home, and the names of the variables that would move an agent's home that are set.
        let seen = try run(#"printf '%s\n' "$HOME" ${CODEX_HOME+CODEX_HOME} ${CLAUDE_CONFIG_DIR+CLAUDE_CONFIG_DIR} ${PI_CODING_AGENT_DIR+PI_CODING_AGENT_DIR}"#)
        let moved = (seen.first == System.home.path ? [] : ["HOME"]) + seen.dropFirst().filter { !$0.isEmpty }
        XCTAssertEqual(moved, [], "children see the user's home")
        guard moved.isEmpty else { return }
        // What agents write there lands in the test home, never in the user's.
        let probes = [".codex", ".claude", ".pi/agent"].map { $0 + "/dispatch-test-probe" }
        _ = try run(probes.map { #"mkdir -p "$HOME/$(dirname \#($0))" && touch "$HOME/\#($0)""# }.joined(separator: " && "))
        XCTAssertEqual(probes.filter { FileManager.default.fileExists(atPath: System.machine.home.path + "/" + $0) }, [])
        XCTAssertEqual(probes.filter { !FileManager.default.fileExists(atPath: System.home.path + "/" + $0) }, [])
    }
}
