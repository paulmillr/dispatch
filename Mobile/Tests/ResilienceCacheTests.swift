import DispatchCore
import XCTest
@testable import DispatchMobile

/// Instant launch from cache: the last-known state of each host is on the device, populates Spaces and Agents before any
/// connection (rows dimmed as stale), and live data reconciles in place without recreating rows or reordering them.
@MainActor
final class ResilienceCacheTests: RecordedCase {
    private func temporaryFile() throws -> URL {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("cache-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try await AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        return folder.appendingPathComponent("host-cache.json")
    }

    /// A cache database in a folder of its own: each call opens it again, as a relaunch does.
    private func temporaryStore() throws -> () throws -> SQLiteKeyValueStore {
        let url = try temporaryFile().deletingLastPathComponent().appendingPathComponent("cache.sqlite")
        return { try SQLiteKeyValueStore(url: url, disposable: true) }
    }

    func testTheCacheIsAPrivateFileThatReadsBack() throws {
        let store = try temporaryStore()
        let host = UUID()
        let cache = HostCache(store: try store())
        cache.replace(ResilienceFixture.entry(), for: host)
        cache.flush()
        let url = try XCTUnwrap(try store().database.location.url)
        let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        XCTAssertEqual((attributes[.posixPermissions] as? NSNumber)?.intValue, 0o600, "owner only")
        XCTAssertEqual(try url.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)

        let read = HostCache(store: try store())
        let entry = try XCTUnwrap(read.entry(host))
        XCTAssertEqual(entry.topology, HostFixture.topology())
        XCTAssertEqual(entry.machine?.identity?.osLabel, "macOS 26.1")
        XCTAssertEqual(entry.following, "tmux")
        XCTAssertEqual(entry.conversations[ResilienceFixture.billingAgent]?.preview, "Run the migration?")

        read.removeAll()
        XCTAssertNil(HostCache(store: try store()).entry(host))
    }

    /// Previews are kept no longer than the list shows; nothing of a transcript beyond them.
    /// An older build's `host-cache.json` moves into the store once; one with fields this build cannot read (a tree that is not the helper's bytes, an entry without a
    /// save time, a row without subagents, another host's entry it cannot read at all) keeps every readable entry and
    /// field.
    func testACacheOfAnOlderShapeKeepsWhatItCanRead() throws {
        let url = try temporaryFile()
        let host = UUID(), other = UUID()
        let file = """
        {"version":1,"hosts":{
          "\(host.uuidString)":{"following":"tmux","backend":1,
            "conversations":{"%5":{"busy":true,"preview":"Run the migration?"}},"tree":{"unknown":1}},
          "\(other.uuidString)":["not an entry"]}}
        """
        try Data(file.utf8).write(to: url)
        let cache = HostCache(store: try SQLiteKeyValueStore.inMemory(disposable: true), legacyURL: url)
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path), "moved in")
        let entry = try XCTUnwrap(cache.entry(host))
        XCTAssertEqual(entry.following, "tmux")
        XCTAssertEqual(entry.multiplexers, [])
        XCTAssertNil(entry.topology, "an unreadable tree alone is dropped")
        XCTAssertEqual(entry.conversations["%5"]?.preview, "Run the migration?")
        XCTAssertEqual(entry.conversations["%5"]?.subagents, 0)
        XCTAssertEqual(entry.saved, .distantPast)
        XCTAssertEqual(entry.shells, [], "no shell tabs before plain SSH")
        XCTAssertNil(cache.entry(other))
    }

    func testOnlyPreviewsAreKept() throws {
        let long = String(repeating: "word ", count: 400)
        let row = HostCacheEntry.Conversation(ChatConversationSummary(preview: long, finished: true))
        XCTAssertEqual(row.preview?.count, HostCacheEntry.Conversation.previewLimit)
        let fields = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(row)) as? [String: Any])
        XCTAssertTrue(Set(fields.keys).isSubset(of: ["busy", "subagents", "attention", "preview", "finished", "lastActivity",
                                                     "waiting", "title"]),
                      "a row's state, its preview, title and time: no transcript")
    }

    /// Before any host answers (the first frame), Spaces and Agents show the cached hosts, their spaces and the agents'
    /// previews and times, all marked stale.
    func testLaunchShowsTheCacheBeforeAnyConnection() throws {
        let studio = ResilienceFixture.host("studio")
        let cache = HostCache()
        cache.replace(ResilienceFixture.entry(), for: studio.id)
        let hosts = ResilienceFixture.sessions([studio], active: false)
        let app = ResilienceFixture.composition(hosts, cache: cache)

        let session = try XCTUnwrap(hosts.session(studio.id))
        XCTAssertEqual(session.multiplexerLine, "tmux 3.7")
        XCTAssertEqual(session.following, "tmux")
        XCTAssertNil(session.route)
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        XCTAssertEqual(workspace.spaces.map(\.name), ["docs", "billing"])
        XCTAssertEqual(workspace.host.home, "/Users/alex")
        XCTAssertEqual(workspace.host.state, .offline)
        let rows = app.conversations.conversations
        XCTAssertEqual(rows.map(\.key.node), [ResilienceFixture.docsAgent, ResilienceFixture.billingAgent], "newest first")
        XCTAssertEqual(rows.map(\.summary.preview), ["Docs are rebuilt.", "Run the migration?"])
        XCTAssertTrue(rows.allSatisfy(\.stale))
        XCTAssertEqual(rows.last?.urgency, .waiting, "needs you, as last seen")
    }

    /// The live data replaces the cached in place: the tabs keep their objects (no row is recreated), the order holds,
    /// and the stale mark goes.
    func testLiveDataReconcilesInPlace() async throws {
        let studio = ResilienceFixture.host("studio")
        let cache = HostCache()
        cache.replace(ResilienceFixture.entry(), for: studio.id)
        // A backend id no node of the tree has (a helper's ids are one space): 9 is a window's in the fixture.
        let live = ResilienceFixture.topology(backend: 99)
        let driver = ScriptedHostSessionDriver { _ in
            [.event(.link(.connecting)), .sleep(.milliseconds(50)),
             .ready(machine: ResilienceFixture.machine(), backends: HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]),
                    topology: live), .hold]
        }
        let hosts = ResilienceFixture.sessions([studio], driver: try await TestSupport.linked(driver, hosts: [studio]))
        let app = ResilienceFixture.composition(hosts, cache: cache)
        let workspace = try XCTUnwrap(app.tabs.workspace(studio.id))
        let before = workspace.tabs.map(ObjectIdentifier.init)
        let spaces = workspace.spaces.map(ObjectIdentifier.init)
        XCTAssertEqual(before.count, 3)
        try await TestSupport.eventually { workspace.host.state == .connected }
        XCTAssertEqual(workspace.tabs.map(ObjectIdentifier.init), before, "the same rows, now live")
        XCTAssertEqual(workspace.spaces.map(ObjectIdentifier.init), spaces)
        XCTAssertEqual(workspace.spaces.first?.backend, 99)
        XCTAssertEqual(cache.entry(studio.id)?.topology, live, "the live snapshot is cached")
    }

    func testAgentsRowsReconcile() async throws {
        let host = UUID()
        let conversations = ChatConversations(source: FixedSummaries(),
                                              markers: ChatMarkers(store: ChatMarkerMemoryStore()),
                                              outbox: ChatOutbox(store: ChatOutboxMemoryStore()),
                                              drafts: ChatDraftRepository(store: ChatDraftMemoryStore()))
        conversations.restore(host: host, summaries: ResilienceFixture.entry().conversations.mapValues(\.summary))
        conversations.update(ChatHostSnapshot(id: host, name: "studio", link: .connecting, topology: HostFixture.topology()))
        XCTAssertEqual(conversations.conversations.map(\.key.node), [ResilienceFixture.docsAgent, ResilienceFixture.billingAgent])
        XCTAssertTrue(conversations.conversations.allSatisfy(\.stale))
        conversations.update(ChatHostSnapshot(id: host, name: "studio", link: .connected, route: 1,
                                              topology: ResilienceFixture.topology(backend: 99)))
        try await TestSupport.eventually { !conversations.conversations.contains(where: \.stale) }
        XCTAssertEqual(conversations.conversations.map(\.key.node), [ResilienceFixture.docsAgent, ResilienceFixture.billingAgent])
        XCTAssertEqual(conversations.conversations.first?.summary.preview, "Docs are rebuilt.")
        XCTAssertEqual(conversations.liveSummaries(host: host).count, 2)
    }

    /// Connected sessions keep the cache current; a removed host's entry goes.
    func testConnectedSessionsFeedTheCacheAndRemovalForgetsIt() async throws {
        let studio = ResilienceFixture.host("studio")
        let cache = HostCache()
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts, cache: cache)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected && session.topologyIsLive }
        _ = try await TestSupport.claude("Say hello for the cached host", route: try XCTUnwrap(session.route))
        try await TestSupport.eventually { cache.entry(studio.id)?.topology != nil }
        let entry = try XCTUnwrap(cache.entry(studio.id))
        XCTAssertEqual(entry.machine?.account?.home, try XCTUnwrap(session.machine?.account?.home))
        XCTAssertEqual(entry.multiplexers.map(\.name), session.multiplexers.map(\.name))
        XCTAssertEqual(entry.multiplexers.map(\.version), session.multiplexers.map(\.version))
        app.hosts.remove(studio.id)
        XCTAssertNil(cache.entry(studio.id))
    }

    /// A plain SSH host's shell tabs are cached (number and the program's title, no screen) and come back ended after a
    /// relaunch; New tab goes on numbering after them (upstream testShellTabsPersistAndComeBackEnded, on real shells
    /// over the fixture's sshd).
    func testShellTabsPersistAndComeBackEnded() async throws {
        let store = try temporaryStore()
        var pi = ResilienceFixture.host("pi")
        pi.helper = false
        let cache = HostCache(store: try store())
        let hosts = try await TestSupport.fixtureSessions([pi], active: true)
        let app = ResilienceFixture.composition(hosts, cache: cache)
        let session = try XCTUnwrap(hosts.session(pi.id))
        try await TestSupport.eventually { session.link == .connected }
        let workspace = try XCTUnwrap(app.tabs.workspace(pi.id))
        XCTAssertEqual(workspace.spaces.map(\.name), ["Shell"])
        let kept = try await app.tabs.newShell(on: pi.id)
        let closed = try await app.tabs.newShell(on: pi.id)
        XCTAssertEqual(cache.entry(pi.id)?.shells.map(\.number), [1, 2])
        let shells = session.shells
        let presence = try XCTUnwrap(shells.presences.presence(shells.presenceKey(try XCTUnwrap(shells.tabs.first).id)))
        let feed = try XCTUnwrap(presence.feed as? MobilePaneFeed)
        try await TestSupport.eventually { presence.current }
        feed.send(Data("printf '\\033]0;build\\007'\n".utf8))
        try await TestSupport.eventually { cache.entry(pi.id)?.shells.first?.title == "build" }
        app.tabs.closeShell(closed.ref)
        XCTAssertEqual(cache.entry(pi.id)?.shells.map(\.number), [1])
        cache.flush()
        hosts.setActive(false)

        let relaunched = ResilienceFixture.sessions([pi], driver: ScriptedHostSessionDriver { _ in [] }, active: false)
        let again = ResilienceFixture.composition(relaunched, cache: HostCache(store: try store()))
        let restored = try XCTUnwrap(relaunched.session(pi.id)).shells
        XCTAssertEqual(restored.tabs.map(\.key), [kept.ref.key])
        XCTAssertEqual(restored.tabs.first?.state, .ended(nil))
        XCTAssertEqual(restored.tabs.first?.title, "build")
        let restoredWorkspace = try XCTUnwrap(again.tabs.workspace(pi.id))
        let space = try XCTUnwrap(restoredWorkspace.shellSpace)
        XCTAssertEqual(space.tabs.map { again.tabs.label(of: $0, host: restoredWorkspace.host) }, ["build"])
        XCTAssertEqual(space.tabs.first?.shell, .ended(nil))
        XCTAssertNil(again.presences.presence(restored.presenceKey(restored.tabs[0].id)), "no screen is kept")
        XCTAssertNil(HostCache(store: try store()).updated(pi.id), "no helper ever answered")
    }
}

/// Summaries as the fixture's agents report them live (docs at 1_800_000_100, billing at 1_800_000_050).
struct FixedSummaries: ChatConversationSource {
    func summaries(_ terminals: [UInt64], route: UInt64) async -> [UInt64: ChatConversationSummary] {
        var result: [UInt64: ChatConversationSummary] = [:]
        if terminals.contains(5) {
            result[5] = ChatConversationSummary(preview: "Docs are rebuilt.", finished: true,
                                                lastActivity: Date(timeIntervalSince1970: 1_800_000_100))
        }
        if terminals.contains(10) {
            result[10] = ChatConversationSummary(attention: "approval", preview: "Run the migration?",
                                                 lastActivity: Date(timeIntervalSince1970: 1_800_000_050))
        }
        return result
    }
}

/// A plain SSH host's shell tabs (docs/ios.md, Plain SSH) in the launch cache.
extension ResilienceCacheTests {
}
