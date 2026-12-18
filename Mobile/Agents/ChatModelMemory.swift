import DispatchCore
import Foundation
import Observation

/// What New chat (M9a) remembers: the last agent used, and per agent the model and effort menus seen for it (choice
/// metadata only; applying a choice still goes through the live conversation's `chat.settings.set`). A new chat has no
/// terminal yet, so no `chat.models` can be asked before it starts. No model or effort is remembered: a new chat starts
/// on the agent's own default (Claude's `/model` default), not on the phone's last pick.
@MainActor @Observable final class ChatModelMemory {
    struct Choice: Codable, Equatable, Identifiable, Sendable {
        let id: String
        let label: String

        init(id: String, label: String) {
            self.id = id
            self.label = label
        }

        init(from decoder: any Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            id = try values.decode(String.self, forKey: .id)
            label = values.lenient(String.self, forKey: .label, default: id)
        }
    }
    struct Agent: Codable, Equatable, Sendable {
        var models: [Choice] = []
        var efforts: [String: [Choice]] = [:]

        init(models: [Choice] = [], efforts: [String: [Choice]] = [:]) {
            self.models = models
            self.efforts = efforts
        }

        /// A missing or unreadable key takes its default; the rest of the file stays (an older file's last model and
        /// effort go).
        init(from decoder: any Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            models = values.lenientArray(Choice.self, forKey: .models)
            efforts = values.lenientDictionary([Lenient<Choice>].self, forKey: .efforts).mapValues { $0.compactMap(\.value) }
        }
    }
    struct Document: Codable, Equatable, Sendable {
        var version = 1
        var agent: String?
        var agents: [String: Agent] = [:]

        init() {}

        init(from decoder: any Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            version = values.lenient(Int.self, forKey: .version, default: 1)
            agent = values.lenient(String.self, forKey: .agent)
            agents = values.lenientDictionary(Agent.self, forKey: .agents)
        }
    }

    static let shared: ChatModelMemory = {
        if let cache = AppLocalStores.shared?.cache {
            return ChatModelMemory(store: cache, legacyURL: Home.support.appendingPathComponent("chat-models.json"))
        }
        return ChatModelMemory(url: Home.support.appendingPathComponent("chat-models.json"))
    }()
    private(set) var document = Document()
    @ObservationIgnored private let url: URL?
    @ObservationIgnored private let store: SQLiteKeyValueStore?

    /// `url` nil keeps everything in memory (tests, previews).
    init(url: URL?) {
        self.url = url
        self.store = nil
        if let url, let data = try? Data(contentsOf: url), let document = try? JSONDecoder().decode(Document.self, from: data) {
            self.document = document
        }
    }

    init(store: SQLiteKeyValueStore, legacyURL: URL? = nil) {
        self.url = nil
        self.store = store
        if let legacyURL {
            _ = try? store.migrateLegacyFileIfNeeded(namespace: LocalStores.Namespace.chatModels, legacyURL: legacyURL) { raw in
                guard (try? JSONDecoder().decode(Document.self, from: raw)) != nil else { return [:] }
                return ["document": raw]
            }
        }
        if let saved = try? store.loadJSON(Document.self, namespace: LocalStores.Namespace.chatModels, key: "document") {
            self.document = saved
        }
    }

    var lastAgent: String? { document.agent }
    func agent(_ key: String) -> Agent { document.agents[key] ?? Agent() }

    /// A chat started with this agent.
    func remember(agent key: String) {
        guard document.agent != key else { return }
        document.agent = key
        save()
    }

    /// Menus a live conversation of this agent showed.
    func remember(agent key: String, models: [AgentModelMenu.Choice]? = nil, efforts: [AgentModelMenu.Choice]? = nil, for model: String? = nil) {
        var agent = agent(key)
        if let models { agent.models = models.map { Choice(id: $0.name, label: $0.detail.isEmpty ? $0.name : $0.detail) } }
        if let efforts, let model { agent.efforts[model] = efforts.map { Choice(id: $0.name, label: $0.detail.isEmpty ? $0.name : $0.detail) } }
        document.agents[key] = agent
        save()
    }

    /// Settings' Remove all data: forgets every choice and deletes the file.
    func removeAll() {
        document = Document()
        if let store { try? store.removeAll(namespace: LocalStores.Namespace.chatModels) }
        if let url { try? FileManager.default.removeItem(at: url) }
    }

    private func save() {
        if let store {
            try? store.saveJSON(document, namespace: LocalStores.Namespace.chatModels, key: "document")
            return
        }
        guard let url, let data = try? JSONEncoder().encode(document) else { return }
        try? PrivateFile.write(data, to: url, excludedFromBackup: true)
    }
}
