import DispatchWire
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// The redesign's foundation for Files (docs/ios.md, Files): the capsule's segments, the Files & git
/// grant and switch, Files' availability per host state, and the tabs' git facts.
@MainActor
final class FilesFoundationTests: RecordedCase {
    func testTheTabPollsOnlyWhileFilesShows() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let fixture = try await factsFixture("files/web")
        let roots = gitAsks("repository").count, branches = gitAsks("branch").count
        let ticks = Ticks()
        let facts = SpaceGitFacts(interval: .seconds(2), sleep: { _ in try await ticks.next() })
        facts.route = { _ in fixture.route }
        let (model, ref) = tabModel()
        var tree = TabsFixtures.app().topology.tree
        for session in tree.sessions.indices {
            for window in tree.sessions[session].windows.indices {
                for pane in tree.sessions[session].windows[window].panes.indices {
                    tree.sessions[session].windows[window].panes[pane].directory = Array(fixture.root.utf8)
                }
            }
        }
        model.sync([TabsHostInput(host: TabsFixtures.host, topology: Mux.Tree(tree, backend: 1))])
        model.segments[ref] = .terminal
        let screen = TabScreen(model: model, ref: ref, path: .constant([.tab(ref)]),
                               terminal: { _, _ in Text("terminal-body") }, chat: { _, _ in Text("chat-body") }, gitFacts: facts)
        let (window, host) = try show(NavigationStack { screen }, size: CGSize(width: 402, height: 874))
        defer { window.isHidden = true }
        try await TestSupport.eventually { self.gitAsks("branch").count - branches == 1 }
        XCTAssertEqual(gitAsks("repository").count - roots, 1)
        XCTAssertFalse(ticks.waiting, "no polling on Terminal")
        // The phone's Files is in the mode button's menu: the View menu's request shows it, as a pick in the menu does.
        try await TestSupport.eventually(timeout: .seconds(2)) {
            accessibilityElements(host.view).contains { $0.accessibilityLabel == "Mode" }
        }
        TabSegment.requestSwitch(ref, to: TabSegment.files)
        try await TestSupport.eventually { ticks.waiting }
        XCTAssertEqual(gitAsks("repository").count - roots, 1, "the root is known")
        ticks.tick()
        try await TestSupport.eventually { self.gitAsks("branch").count - branches == 2 }
        try await TestSupport.eventually { ticks.waiting }
        TabSegment.requestSwitch(ref, to: TabSegment.terminal)
        try await TestSupport.eventually { model.segments[ref] == .terminal }
        ticks.tick()
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(self.gitAsks("branch").count - branches, 2, "hidden: no more polling")
        XCTAssertFalse(ticks.waiting)
        XCTAssertEqual(gitAsks("repository").count - roots, 1)
    }

    func testGitFactsWatchPollsTheBranchOnly() async throws {
        XCTAssertEqual(SpaceGitFacts().interval, .seconds(15))
        XCTAssertEqual(SpaceGitFacts.branchInterval, HostTraffic.interval)
        let fixture = try await factsFixture("files/web")
        let roots = gitAsks("repository").count, branches = gitAsks("branch").count
        let ticks = Ticks()
        let facts = SpaceGitFacts(interval: .seconds(2), sleep: { _ in try await ticks.next() })
        facts.route = { _ in fixture.route }
        let key = SpaceGitFacts.Key(host: UUID(), key: "tmux:app:1")
        let watch = Task { await facts.watch(key, directory: fixture.root) }
        try await TestSupport.eventually { facts.facts(key)?.branch == "main" && ticks.waiting }
        XCTAssertEqual(gitAsks("repository").count - roots, 1)
        XCTAssertEqual(gitAsks("branch").count - branches, 1)
        ticks.tick()
        try await TestSupport.eventually { self.gitAsks("branch").count - branches == 2 }
        XCTAssertEqual(gitAsks("repository").count - roots, 1, "the branch alone")
        try await TestSupport.eventually { ticks.waiting }
        facts.invalidate(host: key.host)
        ticks.tick()
        try await TestSupport.eventually { self.gitAsks("repository").count - roots == 2 }
        try await TestSupport.eventually { ticks.waiting }
        watch.cancel()
        ticks.end()
        await watch.value
        XCTAssertEqual(gitAsks("repository").count - roots, 2, "an ended watch reads no more")
        XCTAssertEqual(gitAsks("branch").count - branches, 3)
    }


    func testFilesExplainsAPlainHostAndNotNowGoesBack() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let (model, ref) = tabModel(plain: true)
        model.segments[ref] = .chat
        let screen = TabScreen(model: model, ref: ref, path: .constant([.tab(ref)]),
                               terminal: { _, _ in Text("terminal-body") }, chat: { _, _ in Text("chat-body") })
        let (window, host) = try show(NavigationStack { screen }, size: CGSize(width: 402, height: 874))
        defer { window.isHidden = true }
        // The phone's Files is in the mode button's menu: the View menu's request shows it, as a pick in the menu does.
        try await TestSupport.eventually(timeout: .seconds(2)) {
            accessibilityElements(host.view).contains { $0.accessibilityLabel == "Mode" }
        }
        TabSegment.requestSwitch(ref, to: TabSegment.files)
        try await TestSupport.eventually(timeout: .seconds(2)) {
            accessibilityElements(host.view).contains { $0.accessibilityLabel == "Files needs the helper on mba2" }
        }
        var labels = accessibilityElements(host.view).compactMap(\.accessibilityLabel)
        XCTAssertTrue(labels.contains("Install helper…"), "\(labels)")
        XCTAssertEqual(model.segments[ref], .files)
        try tap("Not now", in: host.view)
        XCTAssertEqual(model.segments[ref], .chat, "back to the segment shown before Files")
        try await TestSupport.eventually(timeout: .seconds(2)) {
            !accessibilityElements(host.view).contains { $0.accessibilityLabel == "Files needs the helper on mba2" }
        }
        labels = accessibilityElements(host.view).compactMap(\.accessibilityLabel)
        XCTAssertFalse(labels.contains("Install helper…"))
    }

    func testTheCompositionMapsTheSwitchAndTheOutage() async throws {
        var quiet = ResilienceFixture.host("quiet")
        quiet.files = false
        let hosts = try await TestSupport.fixtureSessions([quiet], active: true)
        let app = ResilienceFixture.composition(hosts)
        try await TestSupport.eventually { app.tabs.workspace(quiet.id)?.host.state == .connected }
        let host = try XCTUnwrap(app.tabs.workspace(quiet.id)?.host)
        XCTAssertFalse(host.files)
        XCTAssertEqual(MobileFilesAvailability(host), .notGranted(host: "quiet"))
        XCTAssertNil(host.offlineSince)
    }


    // MARK: Segments

    /// Every tab has Terminal · Chat · Files; a plain SSH shell tab has no Chat. Chat's glyph is the Mac's.
    /// The Files switch on a live connection (upstream testTheFilesSwitchOnALiveConnection, over the fixture's sshd): off,
    /// the helper starts without git; on, a new connection with the whole grant; off again, the running helper's grant is
    /// reduced with no reconnect, and the choice is saved.
    func testTheFilesSwitchOnALiveConnection() async throws {
        var studio = ResilienceFixture.host("studio")
        studio.files = false
        let start = AppHelper.asked.withLock { $0.count }
        func opens() -> [Api.SshOpenParams] {
            AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .ssh(.open(let params)) = $0.command { params } else { nil } } }
        }
        func grants() -> [[String]] {
            AppHelper.asked.withLock { $0.dropFirst(start).compactMap { if case .permission(.set(let grant)) = $0.command { grant.capabilities.sorted() } else { nil } } }
        }
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        try await TestSupport.eventually(timeout: .seconds(30)) { app.tabs.workspace(studio.id)?.host.state == .connected }
        XCTAssertEqual(opens().count, 1)
        XCTAssertEqual(opens().last?.permission?.capabilities?.sorted(), HelperGrant.capabilities(chat: true, files: false).sorted())

        var record = try XCTUnwrap(hosts.store.record(studio.id))
        record.files = true
        hosts.update(record)
        try await TestSupport.eventually(timeout: .seconds(30)) { opens().count == 2 }
        // The host's UDP switch is off (on only when the user turns it on for the host).
        XCTAssertEqual(opens().last?.permission?.capabilities?.sorted(), HelperGrant.capabilities(chat: true, files: true).sorted())
        try await TestSupport.eventually(timeout: .seconds(30)) { app.tabs.workspace(studio.id)?.host.state == .connected }

        record.files = false
        hosts.update(record)
        try await TestSupport.eventually { !grants().isEmpty }
        XCTAssertEqual(grants().first, HelperGrant.capabilities(chat: true, files: false).sorted())
        XCTAssertEqual(opens().count, 2, "no reconnect")
        XCTAssertEqual(hosts.store.record(studio.id)?.files, false, "saved")
        let session = try XCTUnwrap(hosts.session(studio.id))
        let route = try XCTUnwrap(session.route)
        record.files = true
        hosts.update(record)
        await session.grantChange?.value
        XCTAssertEqual(grants().last, HelperGrant.capabilities(chat: true, files: true).sorted())
        XCTAssertEqual(session.route, route)
        XCTAssertEqual(opens().count, 2, "The second login authorized Files")
    }

    func testTheCapsuleOffersFilesOnEveryTab() throws {
        let workspace = TabsFixtures.workspace()
        workspace.apply(TabsFixtures.app().topology)
        XCTAssertEqual(TabSegment.available(for: try XCTUnwrap(workspace.tab("tmux:app:1"))), [.terminal, .chat, .files])
        XCTAssertEqual(TabSegment.available(for: try XCTUnwrap(workspace.tab("tmux:app:3"))), [.terminal, .chat, .files],
                       "a tab without an agent keeps Chat")
        XCTAssertEqual(TabSegment.chat.symbol, "dispatch.chat")
        XCTAssertEqual(TabSegment.files.symbol, "folder")
        XCTAssertEqual(FilesMode.allCases.map(\.symbol), ["folder", "clock.arrow.circlepath"])
        XCTAssertEqual(FilesMode.available(repository: true), [.files, .commits])
        XCTAssertEqual(FilesMode(saved: "review"), .commits, "an earlier build's Review comes back as Commits")
        XCTAssertEqual(FilesMode(saved: "files"), .files)
        XCTAssertNil(FilesMode(saved: "changes"))
        XCTAssertEqual(FilesMode.available(repository: false), [.files], "outside a repository only Files")
    }

    func testAPlainShellTabHasTerminalAndFiles() async throws {
        let shells = try await TestSupport.shell()
        let made = try await shells.newTab()
        XCTAssertNotNil(made)
        let model = ShellFixtures.model()
        model.sync([ShellFixtures.input(shells)])
        let tab = try XCTUnwrap(model.workspace(ShellFixtures.host.id)?.tabs.first { $0.isShell })
        XCTAssertEqual(TabSegment.available(for: tab), [.terminal, .files])
    }

    // MARK: Availability

    // MARK: Grant

    func testTheGrantAddsGitReadAndWritesWithFilesOnly() {
        XCTAssertTrue(HelperGrant.capabilities.contains("git.read"))
        XCTAssertTrue(HelperGrant.capabilities.contains("file.write"))
        XCTAssertEqual(HelperGrant.capabilities, HelperGrant.capabilities.sorted(), "listed in order")
        XCTAssertEqual(HelperGrant.capabilities(chat: true, files: true, udp: true), HelperGrant.capabilities)
        // UDP only with the host's switch on, off by default.
        XCTAssertEqual(Set(HelperGrant.capabilities).subtracting(HelperGrant.capabilities(chat: true, files: true)), ["udp"])
        let noFiles = HelperGrant.capabilities(chat: true, files: false)
        XCTAssertFalse(noFiles.contains("git.read"))
        XCTAssertFalse(noFiles.contains("file.read"))
        XCTAssertEqual(Set(HelperGrant.capabilities(chat: true, files: true)).subtracting(noFiles), ["git.read", "file.read", "file.text", "file.write"])
        let neither = Set(HelperGrant.capabilities(chat: false, files: false))
        XCTAssertFalse(neither.contains { $0.hasPrefix("agent.") || $0 == "hooks.configure" || $0 == "git.read" })
        XCTAssertTrue(HelperGrant.chatOffCapabilities.contains("git.read"))
        for capabilities in [noFiles, Array(neither)] {
            XCTAssertFalse(capabilities.contains("file.write"))
        }
        XCTAssertTrue(HelperGrant.statement.contains("git status, diffs and history"))
        XCTAssertTrue(HelperGrant.statement.contains("saves the files you edit"))
    }

    // MARK: Git facts

    func testInstallHelperTurnsTheHelperOn() async throws {
        let plain = HostRecord(name: "pi", address: "pi.local", user: "alex", auth: .password, helper: false, tintSeed: "pi")
        let start = AppHelper.asked.withLock { $0.count }
        func runs() -> Int {
            AppHelper.asked.withLock { Array($0.dropFirst(start)) }.filter {
                if case .ssh(.open) = $0.command { return true }
                return false
            }.count
        }
        let hosts = try await TestSupport.fixtureSessions([plain], active: true)
        addTeardownBlock { @MainActor in
            for session in hosts.all { await session.disconnect().value }
        }
        hosts.useHelper(host: plain.id)
        let saved = try XCTUnwrap(hosts.store.record(plain.id))
        XCTAssertTrue(saved.helper)
        XCTAssertTrue(saved.chat)
        XCTAssertTrue(saved.files)
        try await TestSupport.eventually { runs() >= 1 }
        let opened = runs()
        hosts.useHelper(host: plain.id)
        try await TestSupport.eventually { runs() == opened + 1 }
    }

    func testGitFactsAskOnlyGrantedConnectedHelpers() async throws {
        let studio = ResilienceFixture.host("studio")
        var quiet = ResilienceFixture.host("quiet", order: 1)
        quiet.files = false
        let plain = HostRecord(name: "pi", address: "pi.local", user: "alex", auth: .password, helper: false, order: 2, tintSeed: "pi")
        let hosts = try await TestSupport.fixtureSessions([studio, quiet, plain], active: true)
        let app = ResilienceFixture.composition(hosts)
        try await TestSupport.eventually {
            [studio.id, quiet.id].allSatisfy { app.tabs.workspace($0)?.host.state == .connected }
                && hosts.session(plain.id)?.isPlain == true
        }
        XCTAssertNotNil(app.gitFacts.route(studio.id))
        XCTAssertNil(app.gitFacts.route(quiet.id), "Files & git off")
        XCTAssertNil(app.gitFacts.route(plain.id), "plain SSH")
        let generation = app.gitFacts.generation(studio.id)
        hosts.session(studio.id)?.disconnect()
        try await TestSupport.eventually { app.tabs.workspace(studio.id)?.host.state == .offline }
        XCTAssertNil(app.gitFacts.route(studio.id), "disconnected")
        XCTAssertGreaterThan(app.gitFacts.generation(studio.id), generation, "a new connection reads the roots again")
    }

    /// Closing a tab takes the screens its Files modes pushed off the stack, in the split's detail column too.
    func testClosingATabTakesItsFilesScreens() {
        let model = TabsSample.model()
        let navigator = SpacesNavigator(model: model)
        let tab = TabRef(host: TabsSample.mba2.id, key: "tmux:app:2")
        let space = SpaceRef(host: tab.host, key: "tmux:app")
        let file = TabsRoute.files(tab, FilesRoute(mode: .files, path: "src/theme.ts"))
        navigator.split = true
        navigator.path = [.space(space), .tab(tab), file]
        XCTAssertEqual(navigator.splitPath.tab, tab)
        XCTAssertEqual(navigator.splitPath.detail, [file])
        navigator.closed(.tab(tab))
        XCTAssertEqual(navigator.path, [.space(space)])
        navigator.path = [.space(space), .tab(tab), file]
        navigator.closed(.space(space))
        XCTAssertEqual(navigator.path, [])
    }

    // MARK: Chrome

    func testChromePieces() {
        XCTAssertEqual(GitStatusBadge.spoken("?"), "Untracked")
        XCTAssertEqual(MobileChangeRow.split("src/components/Sidebar.tsx").folder, "src/components/")
        XCTAssertEqual(MobileChangeRow.split("README.md").folder, "")
        XCTAssertEqual(MobileChangeRow.accessibilityLabel(status: "M", path: "src/main.tsx", added: 3, deleted: 1),
                       "src/main.tsx, Modified, 3 added, 1 deleted")
        XCTAssertEqual(MobileCounts.spoken(added: 0, deleted: 4), "4 deleted")
    }

    // MARK: Support

    private func tabModel(plain: Bool = false, files: Bool = true) -> (MobileTabs, TabRef) {
        let suite = "files-foundation"
        let defaults = UserDefaults(suiteName: suite)!
        defaults.removePersistentDomain(forName: suite)
        let model = MobileTabs(activity: TabActivityStore(), defaults: defaults)
        var host = TabsFixtures.host
        host.plain = plain
        host.files = files
        model.sync([TabsHostInput(host: host, topology: TabsFixtures.app().topology)])
        return (model, TabRef(host: host.id, key: "tmux:app:1"))
    }

    private func show(_ view: some View, size: CGSize = CGSize(width: 402, height: 200)) throws -> (UIWindow, UIViewController) {
        let scene = try XCTUnwrap(TestSupport.windowScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.isHidden = false
        RunLoop.main.run(until: Date().addingTimeInterval(0.4))
        return (window, host)
    }

    private func accessibilityElements(_ view: UIView) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ element: NSObject) {
            if element.isAccessibilityElement { found.append(element) }
            for child in (element.accessibilityElements as? [NSObject]) ?? [] { walk(child) }
            if let view = element as? UIView { for sub in view.subviews { walk(sub) } }
        }
        walk(view)
        return found
    }

    private func tap(_ label: String, in view: UIView) throws {
        let element = try XCTUnwrap(accessibilityElements(view).first { $0.accessibilityLabel == label }, "no \(label)")
        XCTAssertTrue(element.accessibilityActivate(), "\(label) did not activate")
    }

    func testAvailabilityFollowsTheHost() {
        var host = TabsFixtures.host
        XCTAssertEqual(MobileFilesAvailability(host), .available)
        host.files = false
        XCTAssertEqual(MobileFilesAvailability(host), .notGranted(host: "mba2"))
        host.plain = true
        XCTAssertEqual(MobileFilesAvailability(host), .plainSSH(host: "mba2"), "plain SSH first: there is no helper to grant")
        host.plain = false
        host.files = true
        let since = Date(timeIntervalSince1970: 1_800_000_000)
        host.state = .offline
        host.offlineSince = since
        XCTAssertEqual(MobileFilesAvailability(host), .offline(host: "mba2", since: since))
        XCTAssertTrue(MobileFilesAvailability(host).showsModes, "offline keeps the modes, dimmed")
        XCTAssertFalse(MobileFilesAvailability.plainSSH(host: "mba2").showsModes)
        XCTAssertFalse(MobileFilesAvailability.notGranted(host: "mba2").showsModes)
        host.state = .connecting
        XCTAssertEqual(MobileFilesAvailability(host), .available, "a connection being made is not offline (no dimmed frame)")
        host.reconnecting = true
        XCTAssertEqual(MobileFilesAvailability(host), .offline(host: "mba2", since: since), "reconnecting after a drop is")

        XCTAssertEqual(FilesUnavailableView.copy(.plainSSH(host: "mba2"))?.title, "Files needs the helper on mba2")
        XCTAssertEqual(FilesUnavailableView.copy(.plainSSH(host: "mba2"))?.action, "Install helper…")
        XCTAssertEqual(FilesUnavailableView.copy(.notGranted(host: "mba2"))?.title, "Files is not allowed on mba2")
        XCTAssertEqual(FilesUnavailableView.copy(.notGranted(host: "mba2"))?.action, "Change integration…")
        XCTAssertNil(FilesUnavailableView.copy(.available))
        let now = since.addingTimeInterval(125)
        XCTAssertEqual(FilesOfflineAccessory.ago(since, now: now), "2m ago")
        XCTAssertEqual(FilesOfflineAccessory.ago(since, now: since.addingTimeInterval(20)), "just now")
        XCTAssertEqual(FilesOfflineAccessory.ago(since, now: since.addingTimeInterval(3 * 3600)), "3h ago")
    }

    func testEveryHostGrantAndHelperOff() throws {
        for mask in 0..<16 {
            var host = HostRecord(name: "studio", address: "studio.local", user: "alex", auth: .password)
            var draft = HostFeatureDraft()
            draft.helper = mask & 1 != 0
            draft.chat = mask & 2 != 0
            draft.files = mask & 4 != 0
            draft.udp = mask & 8 != 0
            draft.apply(to: &host)
            let saved = try JSONDecoder().decode(HostRecord.self, from: JSONEncoder().encode(host))
            let grant = Set(HelperGrant.selected(saved))
            XCTAssertEqual(grant.isEmpty, !draft.helper)
            XCTAssertEqual(grant.contains("file.write"), draft.helper && draft.files, "\(mask)")
            for capability in HelperGrant.capabilities {
                var expected = draft.helper
                if capability.hasPrefix("agent.") || capability.hasPrefix("hooks.") { expected = expected && draft.chat }
                if capability.hasPrefix("file.") || capability.hasPrefix("git.") { expected = expected && draft.files }
                if capability == "udp" { expected = expected && draft.udp }
                XCTAssertEqual(grant.contains(capability), expected, "\(mask) · \(capability)")
            }
            draft.helper = false
            draft.apply(to: &host)
            XCTAssertFalse(host.helper || host.chat || host.udp || host.files)
            XCTAssertTrue(HelperGrant.selected(host).isEmpty)
        }
    }

    func testTheFilesSwitchFollowsTheHelper() throws {
        var record = HostRecord(name: "ai", address: "ai.local", user: "alex", auth: .password)
        XCTAssertTrue(record.files, "on by default")
        record.helper = false
        XCTAssertFalse(record.files, "turning the helper off turns Files off")
        record.files = true
        XCTAssertFalse(record.files, "and keeps it off")
        XCTAssertFalse(HostRecord(name: "ai", address: "ai.local", user: "alex", auth: .password, helper: false, files: true).files)

        // Saved before the field existed: off; saved without the helper: off whatever the file says.
        let old = try JSONSerialization.data(withJSONObject: ["id": UUID().uuidString, "name": "ai", "address": "ai.local",
                                                              "user": "alex", "auth": ["password": [:]]])
        XCTAssertFalse(try JSONDecoder().decode(HostRecord.self, from: old).files)
        var off = HostRecord(name: "ai", address: "ai.local", user: "alex", auth: .password)
        off.files = false
        XCTAssertFalse(try JSONDecoder().decode(HostRecord.self, from: JSONEncoder().encode(off)).files)

        var draft = HostFeatureDraft()
        XCTAssertTrue(draft.files)
        draft.files = false
        var applied = HostRecord(name: "ai", address: "ai.local", user: "alex", auth: .password)
        draft.apply(to: &applied)
        XCTAssertFalse(applied.files)
        draft.helper = false
        draft.apply(to: &applied)
        XCTAssertFalse(applied.files)
        XCTAssertTrue(HostFeatureDraft(applied).files, "a host saved without the helper gets Files on with it")
    }
    private func factsFixture(_ folder: String) async throws -> (route: UInt64, root: String, home: String) {
        let work = try await TestSupport.work()
        let home = try await AppReplay.call("test.facts.path", work) {
            URL(fileURLWithPath: work).resolvingSymlinksInPath().path
        }
        return (try await TestSupport.open().route, home + "/" + folder, home)
    }

    private func gitAsks(_ item: String) -> [String] {
        AppHelper.asked.withLock { $0 }.compactMap { ask in
            guard case .git(.open(let open)) = ask.command,
                  String(describing: open.key.item).prefix(while: { $0 != "(" }) == item else { return nil }
            return String(decoding: open.key.root, as: UTF8.self)
        }
    }

    func testGitFactsReadTheRootAndTheBranch() async throws {
        let fixture = try await factsFixture("files/review")
        let directory = fixture.root + "/src"
        _ = try await AppReplay.call("test.facts.folder", directory) {
            try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
            return AppReplay.Nothing()
        }
        TestSupport.temporary(directory)
        let facts = SpaceGitFacts()
        facts.route = { _ in fixture.route }
        let start = gitAsks("repository").count, branches = gitAsks("branch").count
        let host = UUID()
        let web = SpaceGitFacts.Key(host: host, key: "tmux:web:1")
        await facts.resolve(web, directory: directory)
        XCTAssertEqual(facts.facts(web), SpaceGitFacts.Facts(directory: directory, root: fixture.root, branch: "dark-mode"))
        XCTAssertEqual(facts.isRepository(web), true)
        XCTAssertEqual(gitAsks("repository").last, directory)
        XCTAssertEqual(gitAsks("branch").last, directory)
        await facts.resolve(web, directory: directory)
        XCTAssertEqual(gitAsks("repository").count - start, 1, "once per folder and connection")
        facts.invalidate(host: host)
        await facts.resolve(web, directory: directory)
        XCTAssertEqual(gitAsks("repository").count - start, 2, "a new connection or grant reads it again")
        let home = SpaceGitFacts.Key(host: host, key: "tmux:home:1")
        await facts.resolve(home, directory: fixture.home)
        XCTAssertEqual(facts.isRepository(home), false)
        XCTAssertNil(facts.facts(home)?.branch)
        XCTAssertEqual(gitAsks("branch").count - branches, 2, "no branch outside a repository")
        XCTAssertNil(facts.facts(web, directory: fixture.home), "facts are for their folder")
        facts.retain(host: host, keys: ["tmux:home:1"])
        XCTAssertNil(facts.facts(web), "a closed tab's facts go")
        XCTAssertNotNil(facts.facts(home))
        facts.forget(host: host)
        XCTAssertNil(facts.facts(home))
    }

    func testGitFactsFollowTheLatestFolder() async throws {
        let fixture = try await factsFixture("files/web")
        let second = fixture.home + "/files/review", third = fixture.home + "/linear-450"
        let gate = Ticks()
        let asked = Asked()
        let reader = SpaceGitFacts.Reader(root: { route, directory in
            await asked.add(directory)
            try await gate.next()
            return try await SpaceGitFacts.helper.root(route, directory)
        }, branch: SpaceGitFacts.helper.branch)
        let facts = SpaceGitFacts(reader: reader)
        facts.route = { _ in fixture.route }
        let key = SpaceGitFacts.Key(host: UUID(), key: "tmux:app:1")
        let previous = SpaceGitFacts.Facts(directory: fixture.root, root: fixture.root, branch: "main")
        facts.seed(key, previous)
        let first = Task { await facts.resolve(key, directory: second) }
        defer { first.cancel(); gate.end() }
        try await TestSupport.eventually { gate.waiting }
        XCTAssertEqual(facts.facts(key), previous, "the previous facts until the read answers")
        await facts.resolve(key, directory: third)
        gate.tick()
        try await TestSupport.eventually { await asked.directories == [second, third] && gate.waiting }
        gate.tick()
        await first.value
        XCTAssertEqual(facts.facts(key)?.directory, third)
        XCTAssertEqual(facts.facts(key)?.root, third)
    }
}

/// The folders a reader was asked for, in order.
private actor Asked {
    private(set) var directories: [String] = []
    func add(_ directory: String) { directories.append(directory) }
}

/// A test's clock for `SpaceGitFacts.watch`: each sleep waits for `tick`; `end` ends them all.
@MainActor
private final class Ticks {
    private var sleepers: [CheckedContinuation<Void, any Error>] = []
    private var ended = false
    var waiting: Bool { !sleepers.isEmpty }

    func next() async throws {
        if ended { throw CancellationError() }
        try await withCheckedThrowingContinuation { sleepers.append($0) }
    }

    func tick() { if !sleepers.isEmpty { sleepers.removeFirst().resume() } }

    func end() {
        ended = true
        for sleeper in sleepers { sleeper.resume(throwing: CancellationError()) }
        sleepers = []
    }
}

extension FilesFoundationTests {
    func testGitFactsNeedTheGrantAndKeepTheLastAnswer() async throws {
        let fixture = try await factsFixture("files/web")
        let route = try await TestSupport.open(capabilities: HelperGrant.capabilities(chat: true, files: false)).route
        let facts = SpaceGitFacts()
        let key = SpaceGitFacts.Key(host: UUID(), key: "tmux:docs:@1")
        let start = gitAsks("repository").count
        facts.route = { _ in nil }
        await facts.resolve(key, directory: fixture.root)
        XCTAssertNil(facts.facts(key))
        XCTAssertEqual(gitAsks("repository").count - start, 0)

        let known = SpaceGitFacts.Facts(directory: fixture.root, root: fixture.root, branch: "main")
        facts.seed(key, known)
        facts.route = { _ in route }
        facts.invalidate(host: key.host)
        await facts.resolve(key, directory: fixture.root)
        XCTAssertEqual(facts.facts(key), known, "a refused read keeps the last facts")
        XCTAssertEqual(gitAsks("repository").count - start, 1)
        await facts.resolve(key, directory: fixture.root)
        XCTAssertEqual(gitAsks("repository").count - start, 2, "a failed read is asked again")
    }
}
