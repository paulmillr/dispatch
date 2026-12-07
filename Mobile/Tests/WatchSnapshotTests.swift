import XCTest
@testable import DispatchMobile

/// The phone's state as the watch gets it (docs/watch.md, Pushing the snapshot): the hosts, the Agents rows in the phone's
/// order, the spaces and tabs, and what blocks a host from connecting without the phone's screen.
@MainActor
final class WatchSnapshotTests: RecordedCase {
    /// Two conversations from real Claude processes on studio; lab remains offline on the phone.
    static func fixture(_ test: XCTestCase) async throws -> (MobileComposition, studio: HostRecord, lab: HostRecord) {
        let studio = ResilienceFixture.host("studio", order: 0), lab = ResilienceFixture.host("lab", order: 1)
        let hosts = try await TestSupport.fixtureSessions([studio, lab])
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        session.connect()
        try await TestSupport.eventually { session.link == .connected && session.topologyIsLive }
        let route = try XCTUnwrap(session.route)
        _ = try await TestSupport.claude("Say hello for the first conversation", route: route, mux: .tmux)
        _ = try await TestSupport.claude("Say hello for the second conversation", route: route, mux: .tmux)
        // Both hello turns ended and the list has their summaries: a reply landing later reorders the rows (newest
        // first) and changes the snapshot under the case. The list fetches summaries only on a topology change, so ask.
        try await TestSupport.eventually {
            await app.conversations.refresh(host: studio.id)
            return app.conversations.conversations.count == 2
                && app.conversations.conversations.allSatisfy { !$0.stale && $0.summary.finished }
        }
        return (app, studio, lab)
    }

    /// The snapshot is the phone's own lists (upstream testTheSnapshotIsThePhonesListsInItsOrder, on two real Claude
    /// conversations in tmux spaces; lab is a host the phone never reached): the hosts in the user's order, the Agents
    /// rows in the phone's order, every space and its tabs in the server's order.
    func testTheSnapshotIsThePhonesListsInItsOrder() async throws {
        let (app, studio, lab) = try await Self.fixture(self)
        let rows = app.conversations.conversations
        let mutedNode = try XCTUnwrap(rows.last).key.node
        app.conversations.setMuted(true, try XCTUnwrap(rows.last))
        let now = Date()
        let snapshot = WatchSnapshotBuilder(composition: app).build(at: now)
        XCTAssertEqual(snapshot.generated, now)
        XCTAssertEqual(snapshot.phone.foreground, app.hosts.active, "the fixture connects studio only, its sessions not active")
        XCTAssertEqual(snapshot.phone.needsYou, app.conversations.needsYouCount)

        XCTAssertEqual(snapshot.hosts.map(\.name), ["studio", "lab"], "the user's order")
        let host = snapshot.hosts[0], offline = snapshot.hosts[1]
        XCTAssertEqual(host.id, studio.id.uuidString)
        XCTAssertEqual(host.state, .connected)
        XCTAssertNotNil(host.system)
        XCTAssertNotNil(host.osLabel)
        XCTAssertTrue(host.live)
        XCTAssertTrue(host.chat)
        XCTAssertNil(host.blocked)
        XCTAssertNotNil(host.lastConnected)
        let tint = try XCTUnwrap(host.tint)
        XCTAssertNotNil(WatchTint.components(tint), "#RRGGBB")
        XCTAssertEqual(tint, WatchSnapshotBuilder.tint(studio.tint))
        XCTAssertEqual(offline.id, lab.id.uuidString)
        XCTAssertEqual(offline.state, .offline)
        XCTAssertNil(offline.tint, "grey, as the phone draws an offline host")
        XCTAssertNil(offline.blocked, "a password host in the foreground")

        XCTAssertEqual(snapshot.conversations.map(\.node), app.conversations.conversations.map(\.key.node), "the phone's Agents order")
        XCTAssertEqual(snapshot.conversations.count, 2)
        for conversation in snapshot.conversations {
            XCTAssertEqual(conversation.host, studio.id.uuidString)
            XCTAssertFalse(conversation.stale)
            XCTAssertFalse(conversation.preview?.contains("\n") ?? false, "flattened onto one line")
            let tab = try XCTUnwrap(snapshot.tabs.first { $0.key == conversation.tab }, "its tab is listed")
            XCTAssertEqual(tab.conversation, conversation.node)
            XCTAssertTrue(tab.chat)
            XCTAssertEqual(snapshot.spaces.first { $0.key == tab.space }?.name, conversation.space, "its space is listed, by name")
        }
        let muted = try XCTUnwrap(snapshot.conversations.first { $0.node == mutedNode })
        XCTAssertTrue(muted.muted)
        XCTAssertNil(muted.dot, "muted: only needs you keeps a dot")
        XCTAssertFalse(muted.needsYou)
        XCTAssertFalse(try XCTUnwrap(snapshot.conversations.first { $0.node != mutedNode }).muted)

        let spaceOrder = snapshot.spaces.map(\.key)
        XCTAssertTrue(snapshot.spaces.allSatisfy { $0.host == studio.id.uuidString })
        XCTAssertEqual(snapshot.tabs.map { spaceOrder.firstIndex(of: $0.space) ?? -1 },
                       snapshot.tabs.map { spaceOrder.firstIndex(of: $0.space) ?? -1 }.sorted(), "tabs follow their spaces' order")

        XCTAssertEqual(WatchCodec.fit(snapshot), snapshot, "far under the limit: nothing left out")
        let decoded = try XCTUnwrap(try WatchCodec.value(WatchSnapshot.self, in: try WatchCodec.message(snapshot)))
        XCTAssertEqual(decoded, snapshot)
    }

    /// A working row the phone has not opened says what the host's list saw, as the phone's Agents row: the agent's
    /// newest words in the turn and the turn's start, "Working…" for the step; an open thread's step by its kind and count.
    func testAWorkingRowSaysWhatThePhonesRowSays() async throws {
        let (app, studio, _) = try await Self.fixture(self)
        let started = Date(timeIntervalSince1970: 1_800_000_900)
        var row = ChatConversation(key: ChatConversationKey(host: studio.id, node: "p:x"), terminal: 7, hostName: "studio", name: "claude",
                                   space: "app", spaceNode: nil, cwd: nil,
                                   chat: 1, agent: nil,
                                   summary: ChatConversationSummary(busy: true), urgency: PaneUrgency(waiting: false, working: true, unread: false),
                                   muted: false, unread: false)
        row.workingNote = "Tests pass, now the docs"
        row.workingSince = started
        let working = WatchSnapshotBuilder(composition: app).conversation(row)
        XCTAssertEqual(working.note, "Tests pass, now the docs")
        XCTAssertEqual(working.workingSince, started)
        XCTAssertEqual(working.step, "Working…")
        XCTAssertNil(working.stepSymbol)
        XCTAssertNil(working.title)

        row.urgency = PaneUrgency(waiting: false, working: false, unread: false)
        let idle = WatchSnapshotBuilder(composition: app).conversation(row)
        XCTAssertNil(idle.note)
        XCTAssertNil(idle.workingSince)
        XCTAssertNil(idle.step)

        let status = TabsStatus(text: "Running shell command…", kind: .run, steps: 4, agents: 2)
        XCTAssertEqual(AgentRow.progress(status), "Run · 4 steps · 2 agents")
        XCTAssertEqual(AgentRow.progressSymbol(status), "apple.terminal")
        XCTAssertEqual(AgentRow.progress(TabsStatus(text: "working")), "Working…")
        XCTAssertNil(AgentRow.progressSymbol(TabsStatus(text: "working")))

        // Before the agent has written in the turn, the user's prompt, in quotes so it is not taken for the agent's.
        XCTAssertEqual(WatchSnapshotBuilder.note(TabsStatus(text: "working", asked: "Rewrite the SSH transport in Swift")),
                       "“Rewrite the SSH transport in Swift”")
        XCTAssertEqual(WatchSnapshotBuilder.note(TabsStatus(text: "working", note: "Tests pass", asked: "Rewrite it")), "Tests pass")
        let long = WatchSnapshotBuilder.note(TabsStatus(text: "working", asked: String(repeating: "word ", count: 80)))
        XCTAssertEqual(long?.last, "”", "cut before the closing quote")
        XCTAssertNil(WatchSnapshotBuilder.note(nil))
    }

    /// The redesign's fields (upstream testRowsTitlesHostStatisticsAndReviews, on the real fixture): a row's name, the
    /// hosts' statistics from the stats source (an override for studio, the sample's for lab), the latency of a
    /// connected host and since when one is offline, the reviews whose Undo is open.
    func testRowsTitlesHostStatisticsAndReviews() async throws {
        let (app, studio, lab) = try await Self.fixture(self)
        let now = Date(timeIntervalSince1970: 1_800_001_000)
        let stats = WatchSampleStats(now: { now })
        let studioStats = WatchHostStats(cpu: 34, memoryUsed: 11 << 30, diskFree: 48 << 30, warnings: [.disk],
                                         history: [20, nil, 34], sampled: now)
        stats.overrides[studio.id] = studioStats
        let reviews = WatchReviewEvents(clock: { now })
        let reviewed = try XCTUnwrap(app.conversations.conversations.first).key
        reviews.post(key: reviewed, agent: "claude", title: "Billing migration", comments: 3, files: 2, window: 8) { true }
        let snapshot = WatchSnapshotBuilder(composition: app, stats: stats, reviews: reviews).build(at: now)

        XCTAssertTrue(snapshot.conversations.allSatisfy { $0.title == nil }, "not sent: the watch titles a row by its name, as the phone")
        XCTAssertTrue(snapshot.conversations.allSatisfy { $0.step == nil }, "not working")

        XCTAssertEqual(snapshot.hosts[0].stats, studioStats)
        let sample = try XCTUnwrap(snapshot.hosts[1].stats, "the sample's derived numbers")
        XCTAssertEqual(sample.history.count, WatchHostStats.historyCount)
        XCTAssertEqual(sample, stats.stats(for: lab.id), "the same each time")
        let session = try XCTUnwrap(app.hosts.session(studio.id))
        XCTAssertEqual(snapshot.hosts[0].latency, session.latency.map(WatchSnapshotBuilder.milliseconds))
        XCTAssertNil(snapshot.hosts[0].offlineSince)
        XCTAssertNil(snapshot.hosts[1].latency, "offline")
        XCTAssertNil(snapshot.hosts[1].offlineSince, "never connected in this run: not known")

        // A connection that ends says when.
        XCTAssertNil(session.droppedAt)
        let before = System.date()
        session.disconnect()
        let dropped = try XCTUnwrap(session.droppedAt)
        XCTAssertGreaterThanOrEqual(dropped, before.addingTimeInterval(-1))
        XCTAssertEqual(WatchSnapshotBuilder(composition: app).build(at: now).hosts[0].offlineSince, dropped)
        XCTAssertNil(WatchSnapshotBuilder(composition: app).build(at: now).hosts[0].stats, "no source: none sent")

        XCTAssertEqual(snapshot.reviews.count, 1)
        XCTAssertEqual(snapshot.reviews[0].node, reviewed.node)
        XCTAssertEqual(snapshot.reviews[0].undoUntil, now.addingTimeInterval(8))
        XCTAssertTrue(WatchSnapshotBuilder(composition: app, reviews: reviews).build(at: now.addingTimeInterval(9)).reviews.isEmpty)
        XCTAssertEqual(WatchSnapshotBuilder.milliseconds(.milliseconds(18)), 18, accuracy: 0.001)
    }

    /// The agent's glyph: the thread's key once it named one, else the bound executable's name.
    func testTheAgentIsTheBindingsExecutable() async throws {
        let (app, _, _) = try await Self.fixture(self)
        let builder = WatchSnapshotBuilder(composition: app)
        let key = try XCTUnwrap(app.conversations.conversations.first).key
        XCTAssertEqual(builder.agent(key, app: "codex"), "codex")
        XCTAssertNil(builder.agent(key, app: nil))
    }

    /// Plain SSH hosts, including a helper installation fallback, stay on the phone.
    func testPlainSSHHostsAreSkipped() async throws {
        let studio = ResilienceFixture.host("studio", order: 0)
        var pi = ResilienceFixture.host("pi", order: 1)
        pi.helper = false
        let lab = ResilienceFixture.host("lab", order: 2)
        let hosts = try await TestSupport.fixtureSessions([studio, pi, lab])
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        session.connect()
        hosts.session(pi.id)?.connect()
        try await TestSupport.eventually { session.link == .connected && hosts.session(pi.id)?.link == .connected }
        let route = try XCTUnwrap(session.route)
        _ = try await TestSupport.claude("Say hello for the watch snapshot", route: route, mux: .tmux)

        addTeardownBlock { try await TestSupport.ask("platform") }
        try await TestSupport.ask("platform", text: "Unknown")
        hosts.session(lab.id)?.connect()
        try await TestSupport.eventually { hosts.session(lab.id)?.link == .connected }
        try await TestSupport.ask("platform")
        XCTAssertEqual(hosts.ordered.map(\.plainSSH), [false, true, true])
        try await TestSupport.eventually { app.tabs.workspaces.contains { $0.id == studio.id && !$0.spaces.isEmpty } }
        let snapshot = WatchSnapshotBuilder(composition: app).build()
        XCTAssertEqual(snapshot.hosts.map(\.name), ["studio"])
        XCTAssertFalse(snapshot.spaces.isEmpty)
        XCTAssertTrue(snapshot.spaces.allSatisfy { $0.host == studio.id.uuidString }, "\(snapshot.spaces.map(\.host))")
        XCTAssertTrue(snapshot.tabs.allSatisfy { $0.host == studio.id.uuidString })
        XCTAssertTrue(snapshot.conversations.allSatisfy { $0.host == studio.id.uuidString })
    }

    func testBlockedHostsInTheBackground() async throws {
        let keys = KeyStore(url: nil, vault: MemoryVault(), keyProtection: .biometry, secureEnclaveAvailable: false)
        let key = try await keys.generateED25519(label: "phone")
        var pi = ResilienceFixture.host("pi")
        pi.auth = .key(key.id)
        let studio = ResilienceFixture.host("studio", order: 1)
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [pi, studio]), keys: keys,
                                                 knownHosts: KnownHostStore(url: nil),
                                                 driver: ScriptedHostSessionDriver(), active: false))
        let app = ResilienceFixture.composition(hosts)
        let background = WatchSnapshotBuilder(composition: app).build()
        XCTAssertFalse(background.phone.foreground)
        XCTAssertEqual(background.hosts.map(\.blocked), [nil, nil], "a software key needs no Face ID")
        XCTAssertEqual(background.hosts.map(\.state), [.offline, .offline])
        XCTAssertFalse(WatchSnapshotBuilder(composition: app).needsFaceID(pi))

        let locked = WatchSnapshotBuilder(composition: app, protectedDataAvailable: false).build()
        XCTAssertTrue(locked.phone.locked)
        XCTAssertEqual(locked.hosts.map(\.blocked), [nil, nil], "never phoneLocked")
    }

    /// The phone's connection failures name the host's address, port and user (docs/security.md, Apple Watch: none of
    /// them crosses); its display name stands in.
    func testAHostsAddressNeverReachesTheWatch() async throws {
        var lab = ResilienceFixture.host("lab")
        lab.address = "10.0.0.7"
        lab.port = 2222
        XCTAssertEqual(WatchSnapshotBuilder.redact("10.0.0.7 didn’t answer on port 2222. Check that it’s awake.", host: lab),
                       "lab didn’t answer on its SSH port. Check that it’s awake.")
        XCTAssertEqual(WatchSnapshotBuilder.redact("The host key of [10.0.0.7]:2222 changed.", host: lab), "The host key of lab changed.")
        XCTAssertEqual(WatchSnapshotBuilder.redact("alex@10.0.0.7: Permission denied", host: lab), "lab: Permission denied")
        var pi = ResilienceFixture.host("raspberry")
        pi.address = "pi"
        XCTAssertEqual(WatchSnapshotBuilder.redact("Can’t find pi. The pipe closed.", host: pi), "Can’t find raspberry. The pipe closed.",
                       "whole names only")

        let failing = ScriptedHostSessionDriver { _ in [.event(.link(.connecting)), .event(.link(.failed("Can’t find 10.0.0.7. Check the address.")))] }
        let hosts = ResilienceFixture.sessions([lab], driver: failing)
        let app = ResilienceFixture.composition(hosts)
        try await TestSupport.eventually { if case .failed = hosts.session(lab.id)?.link { true } else { false } }
        XCTAssertEqual(WatchSnapshotBuilder(composition: app).build().hosts.first?.problem, "Can’t find lab. Check the address.")
    }
}
