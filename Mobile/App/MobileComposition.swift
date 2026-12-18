import DispatchCore
import DispatchWire
import SwiftUI

/// The composition root (docs/ios.md, Architecture and data flow): one `HostSessions` feeds every area. On each change
/// of a host session (its record, link, route, host, tree, followed multiplexer) the Spaces model
/// (`MobileTabs.sync`) and the conversation list (`ChatConversations.update`) get that host's new input in the same
/// main-actor turn; Chat's urgency and status flow back into the Spaces rows; terminal presences stop when a host's
/// route goes away and reattach on the next connection; Pi's optional integration is re-enabled on each connection.
/// Resilience (docs/ios.md): the last-known state of every host is restored from `HostCache` before the first frame and
/// kept current from the live data; a network change retries every session; the background refresh and its
/// notifications; Settings.
@MainActor
final class MobileComposition {
    let hosts: HostSessions
    let tabs: MobileTabs
    let conversations: ChatConversations
    let presences: TerminalPresences
    let navigator: SpacesNavigator
    let cache: HostCache
    let settings: MobileSettings
    /// New chat's last agent and the model menus seen (`chat-models.json`).
    let modelMemory: ChatModelMemory
    /// Platform-boundary services (clock, IDs, paths, environment, power mode).
    let environment: AppEnvironment
    /// Set by `app()`; tests make their own.
    var refresh: BackgroundRefresh?
    /// Notifications and the badge while the app is open (`AgentAlerts`); set by `app()`, tests make their own.
    var alerts: AgentAlerts?
    var network: NetworkPathWatcher?
    /// The Apple Watch link (docs/watch.md); nil where WatchConnectivity is unsupported.
    var watch: WatchBridge?
    /// The tabs' repositories and branches, read through helpers with the Files & git grant.
    let gitFacts = SpaceGitFacts()
    /// The tabs' uncommitted changes (Commits' first row, `installCommitsMode`).
    let workingTree = MobileWorkingTree()
    /// Each tab's Files listing (`installFilesMode`).
    let filesBrowsers = FilesBrowsers()
    /// Each tab's Commits mode: its log, filters and the commits opened (`MobileComposition+CommitsMode.swift`).
    let commits = MobileCommits()
    /// What each host's git facts were last read through: a new route or grant reads them again.
    private struct GitSource: Equatable { let route: UInt64?; let files: Bool }
    private var gitSources: [UUID: GitSource] = [:]
    /// Spaces and Agents see a Chat-off host's topology without agents.
    private let topologies = HostTopologies()
    /// What was last handed to the areas per host; an unchanged host is not synced again (latency ticks).
    private var synced: [UUID: Signature] = [:]
    /// False only for the Debug Spaces sample, whose hosts are not sessions.
    let feedsTabs: Bool
    /// A conversation New chat started: its thread opens with the keyboard up (M3b).
    private var focusing: ChatConversationKey?
    /// Tabs pushed on Chat whose thread has not come on screen yet, and the conversation each opened (`routed`).
    private var pushing: [TabRef: ChatConversationKey] = [:]
    /// The route each host's presences last reattached through (once per connection, on its first live tree).
    private var reattached: [UUID: UInt64] = [:]
    /// The scene's last phase (`scenePhaseChanged`).
    private var scenePhase: ScenePhase?

    init(hosts: HostSessions, tabs: MobileTabs = MobileTabs(), presences: TerminalPresences = .shared,
         markers: ChatMarkers = .shared, outbox: ChatOutbox = .shared, drafts: ChatDraftRepository = .shared,
         cache: HostCache = HostCache(url: nil), settings: MobileSettings = MobileSettings(), modelMemory: ChatModelMemory = .shared,
         feedsTabs: Bool = true, splitMemory: UserDefaults? = nil,
         environment: AppEnvironment = System.makeAppEnvironment()) {
        self.hosts = hosts
        self.tabs = tabs
        self.presences = presences
        self.cache = cache
        self.settings = settings
        self.modelMemory = modelMemory
        self.feedsTabs = feedsTabs
        self.environment = environment
        conversations = ChatConversations(presence: TerminalChatPresence(presences: presences), markers: markers,
                                          outbox: outbox, drafts: drafts)
        conversations.foreground = hosts.active
        navigator = SpacesNavigator(model: tabs, memory: splitMemory)
        navigator.gitFacts = gitFacts
        // Shell tabs keep their presences with the rest (plain SSH).
        hosts.presences = presences
        gitFacts.route = { [weak hosts] id in
            guard let session = hosts?.session(id), session.host.files, !session.plainSSH, session.link.isConnected else { return nil }
            return session.route
        }
        restore()
        wire()
        wireCommits(sample: !feedsTabs)
        sync()
    }

    /// Every saved host's last-known state from the cache, before the first frame: Spaces and Agents are populated at
    /// once (their rows dim their times until live data arrives) and reconcile in place. A plain host's shell tabs come
    /// back as ended cards without a screen.
    private func restore() {
        for session in hosts.ordered {
            guard let entry = cache.entry(session.id) else { continue }
            session.shells.restore(entry.shells)
            conversations.restore(host: session.id, summaries: entry.conversations.mapValues(\.summary),
                                  heard: cache.updated(session.id))
            session.restore(machine: entry.machine, multiplexers: entry.multiplexers, following: entry.following,
                            topology: entry.topology, updated: cache.updated(session.id))
        }
    }

    private func wire() {
        hosts.changed = { [weak self] in self?.sync() }
        conversations.rowsChanged = { [weak self] in
            guard let self else { return }
            self.cacheConversations()
            self.updateBadge()
        }
        conversations.arrived = { [weak self] previous, current in self?.arrived(previous, current) }
        conversations.preferredSpace = { [weak tabs] in tabs?.recentSpace.map { ($0.ref.host, $0.ref.key) } }
        // Agents' chips as the user left them (Spaces' filter is kept the same way, `MobileTabs.query`).
        if feedsTabs {
            let defaults = UserDefaults.standard
            conversations.filter = defaults.string(forKey: Self.agentsFilterKey).flatMap(AgentsFilter.init(rawValue:)) ?? .all
            conversations.filterChanged = { defaults.set($0.rawValue, forKey: Self.agentsFilterKey) }
        }
        // Hosts draw in Settings' colorblind colours, or grey with Color-code hosts off.
        settings.hostColors = .shared
        // The Settings app's Dispatch page: its badge switch reaches the icon as Settings' own does.
        settings.followOutsideChanges { [weak self] in self?.updateBadge() }
        // Close, Detach and Terminate from the phone: those agents leaving is the user's doing, no failure.
        tabs.userClosed = { [weak self] host, panes in
            self?.alerts?.userClosed(panes.map { ChatConversationKey(host: host, node: $0) })
        }
        NotificationRoute.shared.open = { [weak self] key in self?.openChat(key, keyboard: false) }
        let presences = presences
        hosts.routeEnded = { session in presences.stopAll(host: session.id) }
        hosts.chatList = { [weak self, weak conversations] session, list in
            guard let self, let route = session.route, session.topologyIsLive,
                  Self.sameMachine(self.hosts.ordered)[session.id] == nil else { return }
            conversations?.receive(host: session.id, route: route, list: list)
        }
        hosts.postConnect = [Self.enableIntegrations]
        let conversations = conversations
        // The Debug Spaces sample brings its own urgency and lines (M2a's dots and "thinking 48s", the back pill's
        // count); its hosts are not sessions, so Chat has nothing to say about them.
        if feedsTabs {
            wireTabs(conversations)
            navigator.agentLauncher = agentLauncher
            navigator.routed = { [weak self] path, previous in self?.routed(path, from: previous) }
        }
        // Kept transcripts are a convenience: under memory pressure they go first.
        NotificationCenter.default.addObserver(forName: UIApplication.didReceiveMemoryWarningNotification, object: nil,
                                               queue: .main) { [weak conversations] _ in
            MainActor.assumeIsolated { conversations?.forgetTranscripts() }
        }
        #if DEBUG
        if !feedsTabs {
            TabsSample.gitFacts(gitFacts, model: tabs)
            navigator.agentLauncher = TabsSample.agentLauncher
        }
        #endif
    }

    private func wireTabs(_ conversations: ChatConversations) {
        tabs.urgency = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal), let row = conversations.conversation(key) else { return nil }
            return TabUrgency(row)
        }
        tabs.agentState = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal), let row = conversations.conversation(key),
                  !row.stale else { return nil }
            return row.urgency
        }
        tabs.status = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal), let row = conversations.conversation(key) else { return nil }
            // As Agents' rows: the step's kind, never the command or file.
            return Self.status(row, session: conversations.sessions[key], detail: false)
        }
        let presences = presences
        tabs.paneTitle = { host, key in presences.presence(.init(host: host, node: key))?.title }
        tabs.keepsTranscript = { host, key in
            conversations.sessions[ChatConversationKey(host: host, node: key)].map { !$0.transcript.isEmpty } ?? false
        }
        let navigator = navigator, gitFacts = gitFacts, browsers = filesBrowsers, commits = commits
        tabs.filesName = { [weak tabs] tab, mode in
            let ref = tab.ref
            let home = tabs?.workspace(ref.host)?.host.home
            let facts = gitFacts.facts(SpaceGitFacts.Key(host: ref.host, key: ref.key))
            // The newest screen this mode pushed for the tab: a file, a folder's listing, a change or a commit.
            let pushed = navigator.path.reversed().lazy.compactMap { route -> FilesRoute? in
                guard case .files(let owner, let files) = route, owner == ref, files.mode == mode else { return nil }
                return files
            }.first
            func absolute(_ path: String) -> String {
                path.hasPrefix("/") ? FilesPath.normalized(path) : FilesPath.join(facts?.root ?? home ?? "/", path)
            }
            var file: String?
            var folder = browsers.existing(ref)?.folder ?? tab.activePane?.cwd
            if let pushed, let path = pushed.path {
                if pushed.detail == FilesRoute.directory { folder = absolute(path) } else { file = absolute(path) }
            }
            // The iPad shows Commits' commit beside its list rather than pushing it.
            let route = pushed ?? tabs?.paneRoutes[ref]?[mode]
            let commit: String? = if mode != .commits {
                nil
            } else if route?.isUncommitted == true {
                UncommittedDetailScreen.title
            } else {
                route?.revision.flatMap { commits.existing(ref)?.commit($0)?.subject }
            }
            return mode.tab.tabName(file: file, folder: folder, home: home, branch: facts?.branch, commit: commit)
        }
        tabs.conversationTitle = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal) else { return nil }
            return conversations.conversation(key)?.summary.title
        }
        tabs.agentKey = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal) else { return nil }
            return conversations.sessions[key]?.agentKey
        }
        tabs.agentActivity = { host, terminal in
            guard let key = conversations.key(host: host, terminal: terminal) else { return nil }
            return conversations.conversation(key)?.summary.lastActivity
        }
        let tabs = tabs, hosts = hosts
        tabs.shellSessions = { hosts.session($0)?.shells }
        tabs.updated = { hosts.session($0)?.updated }
        // Pull to refresh: the links answer, then every host's rows are read again (the links alone say nothing new
        // about an agent whose thread is not open).
        tabs.refresh = { await hosts.refresh(); await conversations.refreshAll() }
        // New space on a multiplexer the host does not show: the host follows it from now on, as Edit host's choice.
        tabs.follow = { id, name in
            guard var record = hosts.session(id)?.host,
                  let preference = HostRecord.MultiplexerPreference(rawValue: name), record.multiplexer != preference else { return }
            record.multiplexer = preference
            hosts.update(record)
        }
        tabs.needsYouCount = { excluding in
            let here = excluding.flatMap { tabs.tab($0) }.map { tabs.urgency(of: $0) == .needsYou } ?? false
            return max(0, conversations.needsYouCount - (here ? 1 : 0))
        }
    }

    private struct Signature: Equatable {
        let record: HostRecord
        let link: HostLink
        let mode: HostSession.Mode?
        let route: UInt64?
        let topology: Mux.Tree?
        let live: Bool
        let switching: Bool
        let following: String?
        let home: String?
        let sameMachine: String?
        let shells: [ShellSessions.ShellTab]
    }

    /// Hosts that reach a machine and account an earlier host in the list already shows (a LAN and a Tailscale address
    /// of one Mac): the Mac keys a host by machine and uid (`HostRegistry`, `ssh:<machine>:<uid>`) and shows it once, so
    /// here the first connected one shows its spaces and agents and the others name it. Host id → that host's name.
    /// An entry not connected now whose last hello names a machine a connected entry shows names it too: away from
    /// home the LAN entry reconnecting does not list the machine's agents a second time, stale, beside the live ones.
    static func sameMachine(_ sessions: [HostSession]) -> [UUID: String] {
        var first: [String: String] = [:], result: [UUID: String] = [:]
        func machine(_ session: HostSession) -> String? {
            guard let identity = session.machine?.identity, let account = session.machine?.account else { return nil }
            return identity.host + ":" + String(account.uid)
        }
        // A plain SSH host's identity is an earlier helper's: it names no machine now.
        for session in sessions where session.link.isConnected && !session.isPlain {
            guard let key = machine(session) else { continue }
            if let name = first[key] { result[session.id] = name } else { first[key] = session.host.name }
        }
        for session in sessions where !session.link.isConnected && !session.isPlain {
            if let key = machine(session), let name = first[key] { result[session.id] = name }
        }
        return result
    }

    /// Hands every host's current state to Spaces and Agents (cheap when nothing changed).
    func sync() {
        let sessions = hosts.ordered
        let duplicates = Self.sameMachine(sessions)
        var inputs: [TabsHostInput] = []
        var changed = false
        for session in sessions {
            let sameMachine = duplicates[session.id]
            let signature = Signature(record: session.host, link: session.link, mode: session.mode, route: session.route,
                                      topology: session.topology, live: session.topologyIsLive,
                                      switching: session.switchingMultiplexer,
                                      following: session.following, home: session.machine?.account?.home,
                                      sameMachine: sameMachine, shells: session.shells.tabs)
            if synced[session.id] != signature {
                synced[session.id] = signature
                changed = true
                var chat = snapshot(session)
                // The same machine's agents show once, under the host that shows its spaces.
                if sameMachine != nil { chat.topology = nil }
                conversations.update(chat)
                if sameMachine == nil, session.topologyIsLive, let route = session.route, let list = session.latestChatList {
                    conversations.receive(host: session.id, route: route, list: list)
                }
                cache.record(session)
                // A dropped link (or going to the background) keeps when the host last answered.
                cache.record(heard: session.updated, host: session.id)
                cache.record(shells: session.shells.entries, host: session.id)
                if let route = session.route, session.topologyIsLive {
                    // The connection's first live tree: the host's presences attach again by tree key (a stale
                    // snapshot's node ids are another connection's).
                    if reattached[session.id] != route {
                        reattached[session.id] = route
                        if let topology = session.topology { presences.reopen(host: session.id, route: route, topology: topology) }
                    }
                    // A terminal the live topology no longer names (its pane or window closed) keeps no presence: nothing
                    // else ever closes one, and each holds an attachment, a parse task and a render thread.
                    let keeping = Set(session.topology?.order.filter { $0.kind == .pane }.map(\.key) ?? [])
                    presences.prune(host: session.id, keeping: keeping)
                } else if session.route == nil {
                    reattached[session.id] = nil
                }
                // A new connection or grant: the tabs' repositories are read again (not on every topology).
                let source = GitSource(route: session.route, files: session.host.files)
                if gitSources[session.id] != source {
                    gitSources[session.id] = source
                    gitFacts.invalidate(host: session.id)
                }
            }
            var host = input(session)
            if let sameMachine {
                host.topology = nil
                host.host.sameMachine = sameMachine
            }
            inputs.append(host)
        }
        let ids = Set(sessions.map(\.id))
        for id in synced.keys where !ids.contains(id) {
            synced[id] = nil
            reattached[id] = nil
            conversations.remove(host: id)
            conversations.markers.removeAll(host: id)
            presences.closeAll(host: id)
            tabs.dropHost(id)
            topologies.forget(id)
            gitFacts.forget(host: id)
            gitSources[id] = nil
            cache.remove(host: id)
            changed = true
        }
        if feedsTabs, changed || tabs.workspaces.count != inputs.count {
            tabs.sync(inputs)
            // Closed tabs and spaces take their git facts with them.
            for workspace in tabs.workspaces {
                gitFacts.retain(host: workspace.host.id,
                                keys: Set(workspace.tabs.map(\.ref.key)).union(workspace.spaces.map(\.ref.key)))
            }
            // And their Files listings.
            filesBrowsers.retain(Set(tabs.workspaces.flatMap { $0.tabs.map(\.ref) }))
        }
    }

    /// A live conversation changed while the app is open: `AgentAlerts` decides on a banner. A host whose Chat went off
    /// lost its agents' rows, which is no agent stopping.
    private func arrived(_ previous: ChatConversation, _ current: ChatConversation?) {
        // An agent's turn ended (or the agent left): what it changed shows in the uncommitted changes at once.
        if previous.summary.busy, current?.summary.busy != true { workingTree.changed(host: previous.key.host) }
        guard let alerts, hosts.session(previous.key.host)?.host.chat == true else { return }
        let row = current ?? previous
        Task {
            await alerts.arrived(row.key, tab: row.name, host: row.hostName, previous: previous.summary,
                                 current: current?.summary, muted: row.muted)
        }
    }

    /// The badge (`AgentAlerts.waiting`): live rows, so a host offline or a row whose agent left counts as the
    /// background refresh counts it, and the stale rows of a host still connecting (the foreground's reconnect does not
    /// clear it for a moment). In the background the open app leaves it alone: its hosts disconnect after the linger,
    /// which says nothing about the agents (the background refresh sets it from what it reads).
    func updateBadge() {
        guard hosts.active else { return }
        let counted = conversations.conversations.filter { row in
            !row.stale || hosts.session(row.key.host)?.link.isPending == true
        }
        alerts?.badge(waiting: AgentAlerts.waiting(counted.map(\.summary)))
    }

    static let agentsFilterKey = "agents.filter"

    /// The live rows of connected hosts go to the cache (offline rows are the cache's own); a row whose terminal no
    /// longer has an agent goes, so the background refresh does not take its last summary for a stop again.
    private func cacheConversations() {
        for session in hosts.ordered where session.link.isConnected {
            let present = topologies.topology(session).map(ChatConversations.bound) ?? []
            cache.record(conversations: conversations.liveSummaries(host: session.id), present: present, host: session.id)
        }
    }

    /// The app's: the saved hosts over SSH with the cache in the app container, or in Debug the Spaces sample
    /// (`-DispatchTabsSample YES`). Live UI test runs (`DISPATCH_MOBILE_STORE=memory`) and the scripted demo keep the
    /// cache in memory.
    static func app(environment: [String: String] = ProcessInfo.processInfo.environment) -> MobileComposition {
        let hosts = HostSessions.app()
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "DispatchTabsSample") {
            // `-DispatchSplitMemory YES`: the sample keeps the iPad's shown tab and sidebar too (its relaunch tests).
            let memory = UserDefaults.standard.bool(forKey: "DispatchSplitMemory") ? UserDefaults.standard : nil
            // `-DispatchSpacesMockup P1|W0`: the Spaces redesign's mockup data instead (TabsSample+Spaces).
            let tabs = UserDefaults.standard.string(forKey: "DispatchSpacesMockup").map { TabsSample.spacesMockup(variant: $0) }
                ?? TabsSample.model()
            return MobileComposition(hosts: hosts, tabs: tabs, feedsTabs: false, splitMemory: memory)
        }
        let saving = environment["DISPATCH_MOBILE_STORE"] != "memory" && (environment["DISPATCH_MOBILE_SCRIPTED"] ?? "0") == "0"
            && !DemoScenario.enabled
        #else
        let saving = true
        #endif
        // The iPad's shown tab and sidebar (`SpacesNavigator.restoreSplit`) are kept where the cache is.
        // Spaces' filter and OFFLINE group too: a scripted or live-test run starts from the defaults and leaves nothing.
        let hostCache: HostCache = if saving, let cacheStore = AppLocalStores.shared?.cache {
            HostCache(store: cacheStore)
        } else {
            HostCache(url: saving ? HostCache.file : nil)
        }
        let composition = MobileComposition(hosts: hosts, tabs: saving ? MobileTabs() : MobileTabs(defaults: Self.ephemeralDefaults),
                                            cache: hostCache,
                                            splitMemory: saving ? .standard : nil)
        if saving {
            // Review's comments (an earlier build's) have no screen any more: their file goes.
            try? FileManager.default.removeItem(at: Home.support.appendingPathComponent("reviews.json"))
            let archive = ChatHistoryArchive()
            let settings = composition.settings
            archive.enabled = { settings.chatKeepHistory }
            composition.conversations.archive = archive
        }
        let notifier = SystemNotifier()
        let alerts = AgentAlerts(notifier: notifier, settings: composition.settings)
        let conversations = composition.conversations
        alerts.stillGone = { key in !conversations.conversations.contains { $0.key == key } }
        composition.alerts = alerts
        composition.refresh = BackgroundRefresh(
            notifier: notifier, settings: composition.settings, cache: composition.cache,
            markers: composition.conversations.markers, hosts: { [weak hosts] in hosts?.store.hosts ?? [] },
            source: HostSessionsRefreshSource(hosts: hosts))
        let network = NetworkPathWatcher { [weak hosts] in hosts?.networkChanged() }
        network.observed = { [weak hosts] path in
            hosts?.networkPath(satisfied: path.satisfied)
            // A constrained path (Low Data Mode) makes the phone frugal, as Low Power Mode does.
            Frugal.path(constrained: path.constrained)
        }
        Frugal.start()
        // A helper starts at its full rate: a phone frugal from launch tells it (spec "Low-power mode").
        if Frugal.active { HostSessions.frugalToHelper() }
        network.start()
        composition.network = network
        // Frugal mode slows every host's stats sampling (HostStatistics.cadence).
        Task { [weak hosts] in
            for await _ in NotificationCenter.default.notifications(named: Frugal.changed) {
                hosts?.frugalChanged()
            }
        }
        // Also in the in-memory and scripted modes, so simulator demos push snapshots.
        composition.watch = WatchBridge.app(composition)
        if let watch = composition.watch {
            #if DEBUG
            // The scripted hosts' helpers send no statistics: where a host has none, the watch's host screens show the
            // sample's (the demo's hosts sample their own).
            let scripted = (environment["DISPATCH_MOBILE_SCRIPTED"] ?? "0") != "0" || DemoScenario.enabled
            let fallback: (any WatchStatsSource)? = scripted ? WatchSampleStats() : nil
            #else
            let fallback: (any WatchStatsSource)? = nil
            #endif
            // Each host's own stats store, at most one change every 15 s (WatchHostStatsFeed).
            watch.stats = WatchHostStatsFeed(hosts: hosts, fallback: fallback)
        }
        return composition
    }

    /// The scene's phase: the sessions connect or disconnect; going to the background writes the cache and asks for the
    /// next background refresh.
    func scenePhaseChanged(_ phase: ScenePhase) {
        hosts.scenePhaseChanged(phase)
        watch?.scenePhaseChanged()
        alerts?.appActive = phase == .active
        // Agents warms its first rows only in the foreground (`ChatConversations.foreground`), as the hosts connect.
        conversations.foreground = hosts.active
        // Agents' rows read once as the app becomes active: the helpers push their lists' changes, but a connection kept
        // through the background linger is the same route, which `update` would not read again.
        if phase == .active, scenePhase != .active, feedsTabs {
            let conversations = conversations
            Task { await conversations.refreshAll() }
        }
        scenePhase = phase
        if phase == .background {
            conversations.markers.flush()
            conversations.drafts.flush()
            TabActivityStore.shared.save()
            cache.flush()
            AppLocalStores.checkpointAndClose()
            // What the open threads show, saved for reading offline: finished in the background time iOS gives.
            let task = UIApplication.shared.beginBackgroundTask(withName: "chat-history")
            conversations.saveHistory { UIApplication.shared.endBackgroundTask(task) }
            refresh?.schedule()
        }
    }

    /// The app refresh task (`BGAppRefreshTask`, docs/ios.md, Background refresh).
    func backgroundRefresh() async {
        await refresh?.run()
        AppLocalStores.checkpointAndClose()
    }

    /// The tab holding a conversation's terminal.
    func tab(for key: ChatConversationKey) -> TabRef? {
        tabs.workspace(key.host)?.tabs.first { $0.panes.contains { $0.key == key.node } }?.ref
    }

    /// Agents' row tap and New chat's Start: the conversation's tab on its Chat segment (with the keyboard up after
    /// Start).
    func openChat(_ key: ChatConversationKey, keyboard: Bool) {
        guard let ref = pick(key) else { return }
        if keyboard { focusing = key }
        navigator.openChat(ref)
    }

    /// The stack moved (`SpacesNavigator.routed`), in the turn it moved. A tab pushed (or put in the split's detail
    /// column) that opens on Chat opens its conversation now, before its screen is built, so `chat.open` leaves with
    /// the tap (`ChatConversations.opening`): an Agents row, a space's tab, a notification, New chat's Start. A tab
    /// that left the path before its thread showed lets its conversation go (`abandoned`).
    private func routed(_ path: [TabsRoute], from previous: [TabsRoute]) {
        // On a phone's stack a push covers the tab bar, Agents' list with it (an iPad's split shows it beside).
        conversations.agentsListCovered = !navigator.split && !path.isEmpty
        // The iPad's other panes show their tabs too (`PadPanes`): a chat opening there is not abandoned.
        let onPath = Set(path.compactMap(\.tab) + navigator.panes.otherTabs)
        for (ref, key) in pushing where !onPath.contains(ref) {
            pushing[ref] = nil
            conversations.abandoned(key)
        }
        guard let ref = SpacesNavigator.split(path).tab, ref != SpacesNavigator.split(previous).tab,
              let key = chatKey(opening: ref) else { return }
        pushing[ref] = key
        conversations.opening(key)
    }

    /// The conversation a tab shows when it opens: on Chat (its segment as `TabScreen` picks it, `chosenMode`), its
    /// agent's pane; nil when it opens on another segment.
    private func chatKey(opening ref: TabRef) -> ChatConversationKey? {
        guard let tab = tabs.tab(ref), tabs.chosenMode(tab).segment == .chat, TabSegment.available(for: tab).contains(.chat),
              let pane = tab.agentPane else { return nil }
        return ChatConversationKey(host: ref.host, node: pane.key)
    }

    /// A thread of the tab came on screen. When it is not the conversation the push opened (its pane was rebound, or
    /// another pane picked meanwhile), that one is let go now rather than when the tab leaves the path.
    func pushed(_ ref: TabRef, _ key: ChatConversationKey) {
        if let opened = pushing.removeValue(forKey: ref), opened != key { conversations.abandoned(opened) }
        for (other, opened) in pushing where opened == key { pushing[other] = nil }
    }

    /// Agents' Open Terminal: the conversation's tab on its Terminal segment, its pane chosen.
    func openTerminal(_ key: ChatConversationKey) {
        guard let ref = pick(key), let tab = tabs.tab(ref) else { return }
        navigator.open(tab, terminal: true)
    }

    /// The conversation's tab with the conversation's pane chosen: a tab with two agents in a split shows the one asked
    /// for, not its first.
    private func pick(_ key: ChatConversationKey) -> TabRef? {
        guard let ref = tab(for: key) else { return nil }
        if let tab = tabs.tab(ref), let pane = tab.panes.first(where: { $0.key == key.node }) { tab.pick(pane) }
        return ref
    }

    /// The hosts as Agents' empty state and offline section tell them.
    var agentHosts: [AgentsHost] {
        hosts.ordered.map { session in
            AgentsHost(id: session.id, name: session.host.name, state: SpacesHostState(session.link), problem: session.problem,
                       updated: session.updated, listsAgents: session.host.chat && !session.isPlain)
        }
    }

    /// How Agents draws a host: its tint (gray offline) and glyph, as Spaces does.
    var look: ChatHostLook {
        let hosts = hosts
        return ChatHostLook(
            tint: { id in hosts.session(id).map { HostSummary(session: $0).tint } ?? HostTint(hostID: id.uuidString).color },
            glyph: { id in
                guard let record = hosts.session(id)?.host else { return AnyView(Image(systemName: "display").resizable().scaledToFit()) }
                return AnyView(HostGlyph(host: record, size: MobileRow<HostGlyph>.glyphSize))
            })
    }

    /// Every host's last update, for the subtitle under Agents' title (`HostsSubtitle`).
    var freshness: [HostFreshness] {
        hosts.ordered.map { session in
            HostFreshness(id: session.id, name: session.host.name, tint: HostSummary(session: session).tint,
                          state: SpacesHostState(session.link), updated: session.updated)
        }
    }

    /// What Spaces takes from a host session (its topology without agents when the host's Chat is off).
    func input(_ session: HostSession) -> TabsHostInput {
        var input = Self.input(session)
        input.topology = topologies.topology(session)
        return input
    }

    static func input(_ session: HostSession) -> TabsHostInput {
        let record = session.host
        let host = TabsHost(session)
        let override = record.multiplexer == .automatic ? nil : record.multiplexer.rawValue
        return TabsHostInput(host: host, route: session.route, topology: session.topology,
                             multiplexer: session.following ?? override, mode: tabsMode(session), shells: session.shells.tabs)
    }

    /// The mode Spaces lists a host in: its connection's, else plain when the host's Helper switch is off (its next
    /// connection is plain too), else unknown. So while it is not connected a plain host keeps its Shell space, every
    /// card ended; a host that only fell back to plain SSH shows its Shell space only while ended cards are left, until
    /// a connection decides again.
    static func tabsMode(_ session: HostSession) -> HostSession.Mode? {
        session.mode ?? (session.host.helper ? nil : .plain(reason: nil))
    }

    /// What Agents takes from a host session: with Chat off, no agents (the host's conversations are terminals only).
    /// Until the connection's first live tree the route is withheld: the rows are stale and no conversation opens
    /// on node ids of a snapshot from the cache or an earlier helper.
    func snapshot(_ session: HostSession) -> ChatHostSnapshot {
        var snapshot = Self.snapshot(session)
        snapshot.topology = topologies.topology(session)
        return snapshot
    }

    static func snapshot(_ session: HostSession) -> ChatHostSnapshot {
        ChatHostSnapshot(id: session.id, name: session.host.name, link: session.link, problem: session.problem,
                         route: session.topologyIsLive ? session.route : nil, topology: session.topology,
                         live: session.topologyIsLive, pushesList: session.pushesChatList)
    }

    /// A chat tab's line in Spaces (P2, P3), Agents' rows and the watch's rows: while the agent works, its current step
    /// and when its turn started (the rows count "· 48s" from it, the watch's from `workingSince`); while it waits, the
    /// approval or question ("Allow cargo test --workspace?", as the watch's `waitingText`); once done, its last
    /// message. The model stays in the chat; the agent is the row's mark. Reads the session's cached step
    /// (`MobileChatSession.currentStep`), not its transcript, so a streamed word redraws no row. `detail` false (Agents,
    /// Spaces and the watch): the step by its kind only ("Running shell command…"), never the command or file. While
    /// working, `note` is what the agent last said in the turn: the open thread's, else the host's list's newest message
    /// when it is newer than the turn's start (`ChatConversation`).
    static func status(_ row: ChatConversation, session: MobileChatSession?, detail: Bool = true) -> TabsStatus? {
        if let session, session.phase == .verified {
            if session.waitingForUser { return TabsStatus(text: WatchSnapshotBuilder.waiting(session) ?? "needs you") }
            if session.working {
                let step = !detail ? session.currentStepGist ?? "working" : session.currentStep
                    ?? session.activity.flatMap { $0.isEmpty ? nil : $0.prefix(1).uppercased() + $0.dropFirst() } ?? "working"
                return TabsStatus(text: step, since: session.submittedAt ?? session.openTurnStarted ?? session.workingSince,
                                  note: session.currentNote, kind: session.currentStepKind, steps: session.currentStepCount,
                                  agents: session.subagents.count, asked: session.currentPrompt,
                                  thought: session.currentThought)
            }
        }
        if row.summary.waiting { return TabsStatus(text: row.summary.attention ?? "needs you") }
        if let attention = row.summary.attention { return TabsStatus(text: attention) }
        // No thread open: what the host's list says it wrote since the turn began.
        if row.summary.busy { return TabsStatus(text: "working", since: row.workingSince, note: row.workingNote) }
        return row.summary.preview.map { TabsStatus(text: $0) }
    }

    /// New tab's agents (P2e): the host's launches; a start goes through `ChatConversations.start` as New chat's does,
    /// on the agent's own default model, and opens the thread in Chat.
    var agentLauncher: SpacesAgentLauncher {
        let hosts = hosts, conversations = conversations, memory = modelMemory
        return SpacesAgentLauncher(choices: { id in
            guard let route = hosts.session(id)?.route, hosts.session(id)?.host.chat == true,
                  let launches = try? await ChatLink.launches(route: route) else { return [] }
            return launches.map { SpacesAgentChoice(key: $0.key, label: $0.label) }
        }, start: { [weak self] choice, space in
            guard let session = hosts.session(space.ref.host), let route = session.route else { throw TabsFailure.disconnected }
            guard let launch = try await ChatLink.launches(route: route).first(where: { $0.key == choice.key }) else {
                throw TabsFailure(message: "\(choice.label) is no longer on \(session.host.name).")
            }
            let target = ChatSpaceChoice(host: space.ref.host, hostName: session.host.name, key: space.ref.key, name: space.name)
            let key = try await conversations.start(launch, in: target, settings: nil)
            memory.remember(agent: launch.key)
            self?.openChat(key, keyboard: true)
        }, preferred: { memory.lastAgent })
    }

    /// The agents' integrations on every connection, as the Mac's `installHelperIntegrations` does for a newly connected
    /// host: Claude Code's and Codex's hooks and Pi's extension (which does nothing outside the terminals Dispatch can
    /// show) are installed, so an agent started outside Dispatch still asks here (the helper keeps that per connection,
    /// docs/ios.md, Helper contract). With Chat off the grant has no `hooks.configure` and nothing changes.
    static let enableIntegrations: HostPostConnectStep = { session, route in
        guard session.host.chat, let launches = try? await ChatLink.launches(route: route) else { return }
        for launch in launches {
            _ = try? await ChatLink.setup(route: route, key: launch.key, enabled: true, terminal: nil)
        }
    }

    #if DEBUG
    /// The Chat demo's conversations behind the Spaces sample's agent tabs, made on first use (with its helper peer).
    private lazy var sampleChat: ChatConversations = ChatDemo.conversations(screen: "M4a")
    #endif

    private func headerSession(_ tab: MobileTab, _ pane: MobilePane, sample: Bool) -> MobileChatSession {
        #if DEBUG
        if sample { return sampleChat.session(for: ChatConversationKey(host: ChatDemo.host, node: "tmux:s:$0:%0")) }
        #endif
        return conversations.session(for: ChatConversationKey(host: tab.ref.host, node: pane.key))
    }

    /// The Terminal and Chat segments of a tab (`TabScreen`).
    var content: TabsContent {
        let hosts = hosts, presences = presences, conversations = conversations, tabs = tabs, memory = modelMemory
        let navigator = navigator
        #if DEBUG
        // The Spaces sample's hosts are not sessions: its tabs show M6a's dev server so the Terminal segment has a
        // screen (screenshots, the fidelity pairs).
        let sample = !feedsTabs
        #else
        let sample = false
        #endif
        var content = TabsContent(
            terminal: { tab, pane in
                #if DEBUG
                if sample {
                    // `-DispatchTerminalSample theme`: the terminal mockups' screen (T1, T2) instead of M6a's.
                    let screen = UserDefaults.standard.string(forKey: "DispatchTerminalSample") == "theme"
                        ? TerminalFixtures.viteTheme : TerminalFixtures.viteDev
                    let output = Data(String(repeating: "\r\n", count: 60).utf8) + screen
                    return AnyView(TerminalSegmentView(feed: ScriptedTerminalFeed.sample(output: output)))
                }
                #endif
                if tab.isShell {
                    return AnyView(ShellSegment(hosts: hosts, presences: presences, navigator: navigator, tab: tab, pane: pane))
                }
                return AnyView(TerminalSegment(hosts: hosts, presences: presences, tab: tab, pane: pane))
            },
            chat: { tab, pane in
                #if DEBUG
                if sample {
                    // The sample's hosts have no conversations: its agent tabs show the Chat demo's M4a thread.
                    let key = ChatConversationKey(host: ChatDemo.host, node: "tmux:s:$0:%0")
                    let space = tabs.workspace(tab.ref.host)?.space(of: tab)?.name ?? tab.name
                    return AnyView(ChatThreadView(session: self.sampleChat.session(for: key), space: space, tab: tab.name,
                                                  directory: pane.cwd, homes: HomePath(account: "/Users/alex"), memory: ChatDemo.memory))
                }
                #endif
                let key = ChatConversationKey(host: tab.ref.host, node: pane.key)
                let space = tabs.workspace(tab.ref.host)?.space(of: tab)?.name ?? tab.name
                let focus = self.focusing == key
                if focus { self.focusing = nil }
                // One view per conversation: no state (scroll position, draft field, sheets) carries to another.
                // On screen, what arrives for the thread shows in it, not as a banner (`AgentAlerts.onScreen`).
                return AnyView(ChatThreadView(session: conversations.session(for: key), space: space, tab: tab.name, directory: pane.cwd,
                                              homes: HomePath(hosts.session(key.host)?.machine), focusOnAppear: focus, seen: { conversations.markSeen(key) }, memory: memory)
                    .onAppear { self.alerts?.onScreen.insert(key); self.conversations.shown(key); self.pushed(tab.ref, key) }
                    .onDisappear { self.alerts?.onScreen.remove(key); self.conversations.hidden(key) }
                    .id(key))
            },
            terminalDirectory: { tab, pane in
                if sample { return nil }
                return presences.presence(.init(host: tab.ref.host, node: pane.key))?.directory
            },
            files: filesContent,
            gitFacts: gitFacts)
        content.chatHeader { tab, pane in self.headerSession(tab, pane, sample: sample) }
        return content
    }

    /// The Files segment's modes: the host actions here, each mode's slot from its area's own file
    /// (`installFilesMode`, `installCommitsMode`).
    var filesContent: FilesModeContent {
        let hosts = hosts
        var content = FilesModeContent()
        content.installHelper = { hosts.useHelper(host: $0) }
        content.reconnect = { hosts.session($0)?.retryNow() }
        installFilesMode(&content.files)
        installCommitsMode(&content.commits)
        return content
    }

    /// Hosts' sheets presented from Spaces: New host (M8a) and Edit host (Files' Change integration…).
    var hostViews: SpacesHostViews {
        let hosts = hosts
        return SpacesHostViews(
            newHost: { done in hosts.newHostSheet(created: { done($0) }) },
            edit: { id in hosts.editHostSheet(id) },
            prepareNewHost: { hosts.keys.prepare($0) },
            statsLine: { [feedsTabs] id in
                #if DEBUG
                if !feedsTabs { return TabsSample.statsLine(id) }
                #endif
                return hosts.session(id).flatMap(Self.statsLine)
            })
    }

    /// The preferences of a run that saves nothing (`DISPATCH_MOBILE_STORE=memory`, the scripted hosts, the demo):
    /// a suite emptied at each launch.
    static var ephemeralDefaults: UserDefaults {
        let name = "dispatch-ephemeral"
        let defaults = UserDefaults(suiteName: name) ?? .standard
        defaults.removePersistentDomain(forName: name)
        return defaults
    }

    /// P3's host row: "34% cpu · 34% mem · 18 ms" from the host's stats and latency; nil before a sample, or while the
    /// host is not connected (the row says how it is instead).
    static func statsLine(_ session: HostSession) -> String? {
        guard session.link.isConnected else { return nil }
        let sample = session.stats.sample
        let parts = [sample?.cpu.map { "\(Int($0.rounded()))% cpu" }, sample?.memoryPercent.map { "\(Int($0.rounded()))% mem" },
                     session.latency.map(HostSummary.milliseconds)].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// New space for New chat (M9a): its form over New chat (for the recent space's host, as from New tab's picker), or
    /// the quick menu's places on the connected hosts; either way the space becomes the chat's.
    var newChatSpaces: NewChatSpaceMaker {
        let tabs = tabs, navigator = navigator, hostViews = hostViews
        return NewChatSpaceMaker(
            destinations: { NewSpaceDestination.all(tabs.workspaces) },
            quick: { try await navigator.makeSpace($0).space },
            form: { created in
                AnyView(NewSpaceSheet(model: tabs, host: tabs.recentSpace?.ref.host, hostViews: hostViews) { created($0.space) }
                    .tint(.dispatchPink))
            })
    }
}

/// A tab's Terminal segment: its node's presence (shared with Chat), attached through the host's current route.
private struct TerminalSegment: View {
    let hosts: HostSessions
    let presences: TerminalPresences
    let tab: MobileTab
    let pane: MobilePane

    var body: some View {
        let key = TerminalPresences.Key(host: tab.ref.host, node: pane.key)
        // One branch online and offline: a link that drops or comes back keeps the same view (its host view, keyboard
        // and capsule state) showing the same presence.
        if let presence = presence(key) {
            // Attached while on screen (and while a chat needs it); hidden, it keeps its last screen detached.
            TerminalSegmentView(presence: presence).id(key)
                .onAppear { presences.retain(key) }
                .onDisappear { presences.release(key) }
        } else {
            let session = hosts.session(tab.ref.host)
            VStack(spacing: 6) {
                Text(session?.link.isPending == true ? "Connecting to \(session?.host.name ?? "the host")…"
                     : "\(session?.host.name ?? "The host") is offline.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                if let problem = session?.problem {
                    Text(problem)
                        .font(.footnote)
                        .foregroundStyle(.tertiary)
                        .multilineTextAlignment(.center)
                }
            }
            .padding(.horizontal, 24)
        }
    }

    /// Connected: the node's presence through the host's route; offline, or before the connection's first live
    /// tree (the pane's id may be another connection's): the last screen stays readable.
    private func presence(_ key: TerminalPresences.Key) -> TerminalPresence? {
        guard let session = hosts.session(tab.ref.host), let route = session.route, session.topologyIsLive else {
            return presences.presence(key)
        }
        return presences.current(key, pane: pane, session: session, route: route)
    }
}

/// A plain shell tab's Terminal segment: its presence, which `ShellSessions` keeps attached while the tab lives (this
/// view's own use comes and goes with it on screen, as any segment's). Once the shell ended (its exit, or the
/// connection's) the ended card offers New shell and Close over the last screen; a tab the launch cache brought back
/// has no screen, only the card.
private struct ShellSegment: View {
    let hosts: HostSessions
    let presences: TerminalPresences
    let navigator: SpacesNavigator
    let tab: MobileTab
    let pane: MobilePane

    var body: some View {
        let key = TerminalPresences.Key(host: tab.ref.host, node: pane.key)
        let state = hosts.session(tab.ref.host)?.shells.tab(key: pane.key)?.state ?? tab.shell
        let ref = tab.ref
        let card = TerminalEndedCard(ended: state?.isLive == false,
                                     newShell: { navigator.newShell(host: ref.host) },
                                     close: { navigator.actions.close(.tab(ref), .close) })
        if let presence = presences.presence(key) {
            TerminalSegmentView(presence: presence, ended: card).id(key)
                .onAppear { presences.retain(key) }
                .onDisappear { presences.release(key) }
        } else {
            TerminalEndedCardView(card: card, detail: state?.exitDetail)
                .frame(maxWidth: 404)
                .padding(.horizontal, 16)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.black)
        }
    }
}

/// Chat's terminal side over the Terminal area's presences: a verified conversation keeps its terminal attached (the
/// helper reads its screen only while a client attaches it: docs/ios.md, Helper contract) as one of the presence's
/// users; its release lets the attachment go unless the Terminal segment shows it.
@MainActor
final class TerminalChatPresence: ChatTerminalPresence {
    let presences: TerminalPresences
    /// The conversations holding a use of their presence (retain may come again with a new id after a reconnect).
    private var holding: Set<ChatConversationKey> = []
    init(presences: TerminalPresences) { self.presences = presences }

    func retain(_ key: ChatConversationKey, terminal: UInt64, route: UInt64) {
        let node = TerminalPresences.Key(host: key.host, node: key.node)
        // The feed first, so the use attaches through this route and id, never the previous connection's.
        _ = presences.open(node, feed: MobilePaneFeed(route: route, terminal: terminal), terminal: terminal, route: route)
        if holding.insert(key).inserted { presences.retain(node, viewing: false) }
    }

    func release(_ key: ChatConversationKey) {
        guard holding.remove(key) != nil else { return }
        presences.release(.init(host: key.host, node: key.node), viewing: false)
    }

    func attached(_ key: ChatConversationKey) -> Bool {
        presences.presence(.init(host: key.host, node: key.node))?.attached == true
    }

    func sending(_ key: ChatConversationKey, _ busy: Bool) {
        presences.presence(.init(host: key.host, node: key.node))?.chat(key, sending: busy)
    }
}

extension TerminalPresences {
    /// The app's presences, shared by the Terminal segments and Chat.
    static let shared = TerminalPresences()

    /// After a reconnect: each of the host's presences in use whose node the new tree names attaches through `route`
    /// (the others take the new feed when they are used again).
    func reopen(host: UUID, route: UInt64, topology: Mux.Tree) {
        for node in topology.order where node.kind == .pane && !node.detached {
            let key = Key(host: host, node: node.key)
            guard presence(key) != nil, inUse(key) else { continue }
            _ = open(key, feed: MobilePaneFeed(route: route, terminal: node.id), terminal: node.id, route: route)
        }
    }

    /// The host was removed: its presences go.
    func closeAll(host: UUID) {
        for key in keys(host: host) { close(key) }
    }

    /// The host's presences of terminals that are gone (not in `keeping`, the live topology's terminal keys) go. Shell
    /// tabs' presences are not the topology's: their `ShellSessions` closes them.
    func prune(host: UUID, keeping: Set<String>) {
        for key in keys(host: host) where !keeping.contains(key.node) && !ShellSessions.isKey(key.node) { close(key) }
    }
}

extension TabsHost {
    /// A host session as Spaces draws it: name, tint (gray offline), glyph system, the account's home, state, order,
    /// and the multiplexer its spaces come from.
    @MainActor init(_ session: HostSession) {
        let record = session.host
        self.init(id: record.id, name: record.name, tint: HostSummary(session: session).tint, system: record.system,
                  home: session.machine?.account?.home, loginHome: session.machine?.account?.loginHome,
                  state: SpacesHostState(session.link), order: record.order,
                  // A plain connection's Shell space is this connection's own: live, not stale.
                  live: (session.topologyIsLive || session.isPlain) && !session.switchingMultiplexer,
                  multiplexer: session.spacesMultiplexer, plain: session.plainSSH,
                  files: record.files, reconnecting: Self.reconnecting(session.link), offlineSince: Self.offlineSince(session))
    }

    @MainActor static func reconnecting(_ link: HostLink) -> Bool {
        if case .reconnecting = link { true } else { false }
    }

    /// When the host went offline: the reconnect's start, else its last connection; nil while connected or connecting.
    @MainActor static func offlineSince(_ session: HostSession) -> Date? {
        switch session.link {
        case .connected, .connecting, .authenticating, .bootstrapping: nil
        case .reconnecting(_, let since, _): since
        case .disconnected, .failed: session.host.lastConnected
        }
    }
}

extension TabUrgency {
    /// A conversation's urgency as Spaces shows it: needs you, working and an unseen result; a muted conversation keeps
    /// only needs you (its dot, `ChatConversation.dot`).
    init?(_ row: ChatConversation) {
        switch row.urgency {
        case .waiting: self = .needsYou
        case .running where !row.muted: self = .working
        case .unread where !row.muted: self = .unseen
        default: return nil
        }
    }
}
