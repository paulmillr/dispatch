import DispatchWire
import Foundation
import Synchronization
import XCTest
@testable import DispatchMobile

enum ResilienceFixture {
    /// The opened host, with this account home.
    static func machine(home: String = "/Users/alex") -> Api.SshHost { HostFixture.machine(home: home) }

    /// `HostFixture.topology()` under another backend id, as a reconnect's helper reports the same server.
    static func topology(backend: UInt16) -> Mux.Tree { Mux.Tree(HostFixture.topology().tree, backend: backend) }

    /// The fixture tree's agent-bound panes: "%5" in docs, "%10" in billing.
    static let docsAgent = "%5", billingAgent = "%10"

    static func host(_ name: String, chat: Bool = true, order: Int = 0) -> HostRecord {
        HostRecord(name: name, address: name + ".local", user: "alex", auth: .password, chat: chat, order: order, tintSeed: name)
    }

    @MainActor
    static func sessions(_ records: [HostRecord], driver: any HostSessionDriver = ScriptedHostSessionDriver(),
                         active: Bool = true, vault: MemoryVault = MemoryVault(),
                         knownHosts: KnownHostStore = KnownHostStore(url: nil)) -> HostSessions {
        TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: records),
                     keys: KeyStore(url: nil, vault: vault, keyProtection: .none, secureEnclaveAvailable: false),
                     knownHosts: knownHosts, driver: driver, active: active))
    }

    @MainActor
    static func composition(_ hosts: HostSessions, cache: HostCache = HostCache(url: nil),
                            markers: ChatMarkers = ChatMarkers(store: ChatMarkerMemoryStore()),
                            outbox: ChatOutbox = ChatOutbox(store: ChatOutboxMemoryStore()),
                            drafts: ChatDraftRepository = ChatDraftRepository(store: ChatDraftMemoryStore()),
                            settings: MobileSettings? = nil, modelMemory: ChatModelMemory = ChatModelMemory(url: nil),
                            tabs: MobileTabs? = nil) -> MobileComposition {
        let defaults = UserDefaults(suiteName: "resilience-\(UUID().uuidString)")!
        let composition = MobileComposition(hosts: hosts, tabs: tabs ?? MobileTabs(activity: TabActivityStore(url: nil), defaults: defaults),
                                 presences: TerminalPresences(), markers: markers, outbox: outbox, drafts: drafts,
                                 cache: cache, settings: settings ?? MobileSettings(defaults: defaults), modelMemory: modelMemory)
        let memory = WorkingTreeMemory()
        composition.workingTree.reader = { [weak composition] host in
            composition?.gitFacts.route(host).map { TestSupport.workingTreeReader($0, memory: memory) }
        }
        return composition
    }

    /// A cache entry for a host as the app last saw it: the fixture's hello, tmux, the topology and two rows.
    static func entry(saved: Date = Date(timeIntervalSince1970: 1_800_000_000)) -> HostCacheEntry {
        var entry = HostCacheEntry(saved: saved)
        entry.machine = machine()
        entry.multiplexers = HostFixture.backends(["tmux"], versions: ["tmux": "3.7"]).multiplexers
        entry.following = "tmux"
        entry.topology = HostFixture.topology()
        entry.conversations = [
            docsAgent: .init(ChatConversationSummary(preview: "Docs are rebuilt.", finished: true,
                                                     lastActivity: Date(timeIntervalSince1970: 1_800_000_100))),
            billingAgent: .init(ChatConversationSummary(attention: "approval", preview: "Run the migration?",
                                                        lastActivity: Date(timeIntervalSince1970: 1_800_000_050))),
        ]
        return entry
    }
}

/// Values appended from any task, read in the test.
final class Recorder<Value: Sendable>: Sendable {
    private let storage = Mutex<[Value]>([])
    func append(_ value: Value) { storage.withLock { $0.append(value) } }
    var values: [Value] { storage.withLock { $0 } }
}
