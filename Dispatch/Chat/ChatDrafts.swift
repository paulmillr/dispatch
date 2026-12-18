import DispatchCore
import Foundation
import Observation

struct ChatDraft: Codable, Identifiable, Equatable {
    var id = System.uuid()
    var title: String?
    var text = ""
    /// Editor mode: Return inserts a newline and ⌘⏎ sends. On by ⌘E or a multi-line paste; a newline typed with ⌥⏎ or
    /// ⇧⏎ leaves it as it is. A new draft starts out of it.
    var multiline = false
    var selection = NSRange(location: 0, length: 0)
    var modified = Date()
    // A restored copy may need a new UI identity, but retains this version ID.
    var revision = System.uuid()
    /// Files already stored on the conversation's host (`attachments.put`); uploads still running are the composer's.
    var attachments: [ChatAttachment] = []
    var label: String {
        title ?? String(text.components(separatedBy: .newlines).first { !$0.trimmingCharacters(in: .whitespaces).isEmpty }?.prefix(36)
            ?? attachments.first?.name.prefix(36) ?? "Draft")
    }
    var isEmpty: Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachments.isEmpty }
}

extension ChatDraft {
    private enum CodingKeys: String, CodingKey { case id, title, text, multiline, selection, modified, revision, attachments }

    // Drafts saved before attachments existed have no `attachments`.
    init(from decoder: any Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        self.init()
        id = try values.decode(UUID.self, forKey: .id)
        title = try values.decodeIfPresent(String.self, forKey: .title)
        text = try values.decode(String.self, forKey: .text)
        multiline = try values.decode(Bool.self, forKey: .multiline)
        selection = try values.decode(NSRange.self, forKey: .selection)
        modified = try values.decode(Date.self, forKey: .modified)
        revision = try values.decode(UUID.self, forKey: .revision)
        attachments = try values.decodeIfPresent([ChatAttachment].self, forKey: .attachments) ?? []
    }

    func encode(to encoder: any Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encodeIfPresent(title, forKey: .title)
        try values.encode(text, forKey: .text)
        try values.encode(multiline, forKey: .multiline)
        try values.encode(selection, forKey: .selection)
        try values.encode(modified, forKey: .modified)
        try values.encode(revision, forKey: .revision)
        if !attachments.isEmpty { try values.encode(attachments, forKey: .attachments) }
    }
}

/// A conversation's draft: one, kept as it is typed. `recovery` holds what is being delivered, so a failed send comes
/// back; `aside` the draft an iPhone queue edit set aside until it ends. `saved` and `selected` are read only from older
/// files (named saved drafts, since removed), whose drafts load folded into the one draft.
struct ChatDraftBucket: Codable {
    var working = ChatDraft()
    var saved: [ChatDraft] = []
    var selected: UUID?
    var recovery: [UUID: ChatDraft] = [:]
    var aside: ChatDraft?
    var isEmpty: Bool { working.isEmpty && saved.isEmpty && recovery.isEmpty && aside == nil }
}

@MainActor protocol ChatDraftPersistence {
    func load() throws -> [String: ChatDraftBucket]
    func save(_ buckets: [String: ChatDraftBucket]) throws
}

@MainActor final class ChatDraftFileStore: ChatDraftPersistence {
    struct Document: Codable { var version = 1; var buckets: [String: ChatDraftBucket] }
    let url: URL
    init(url: URL = Home.support.appendingPathComponent("drafts.json")) { self.url = url }
    func load() throws -> [String: ChatDraftBucket] {
        guard FileManager.default.fileExists(atPath: url.path) else { return [:] }
        let data = try Data(contentsOf: url)
        let document = try JSONDecoder().decode(Document.self, from: data)
        guard document.version == 1 else { throw CocoaError(.fileReadUnknown) }
        let permissions = try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber
        if permissions?.intValue != 0o600 { try PrivateFile.write(data, to: url, excludedFromBackup: true) }
        return document.buckets
    }
    func save(_ buckets: [String: ChatDraftBucket]) throws {
        try PrivateFile.write(JSONEncoder().encode(Document(buckets: buckets)), to: url, excludedFromBackup: true)
    }
}

@MainActor final class ChatDraftSQLiteStore: ChatDraftPersistence {
    private let store: SQLiteKeyValueStore
    private let legacyURL: URL?

    init(store: SQLiteKeyValueStore, legacyURL: URL? = Home.support.appendingPathComponent("drafts.json")) {
        self.store = store
        self.legacyURL = legacyURL
    }

    func load() throws -> [String: ChatDraftBucket] {
        if let legacyURL {
            _ = try store.migrateLegacyFileIfNeeded(namespace: LocalStores.Namespace.drafts, legacyURL: legacyURL) { raw in
                let document = try JSONDecoder().decode(ChatDraftFileStore.Document.self, from: raw)
                guard document.version == 1 else { throw CocoaError(.fileReadUnknown) }
                let encoder = JSONEncoder()
                return try document.buckets.mapValues { try encoder.encode($0) }
            }
        }
        let rows = try store.loadAll(namespace: LocalStores.Namespace.drafts)
        let decoder = JSONDecoder()
        var buckets: [String: ChatDraftBucket] = [:]
        buckets.reserveCapacity(rows.count)
        for (scope, data) in rows {
            buckets[scope] = try decoder.decode(ChatDraftBucket.self, from: data)
        }
        return buckets
    }

    func save(_ buckets: [String: ChatDraftBucket]) throws {
        let encoder = JSONEncoder()
        var encoded: [String: Data] = [:]
        encoded.reserveCapacity(buckets.count)
        for (scope, bucket) in buckets {
            encoded[scope] = try encoder.encode(bucket)
        }
        try store.replaceAll(encoded, namespace: LocalStores.Namespace.drafts)
    }
}

@MainActor private final class ChatDraftFailingStore: ChatDraftPersistence {
    let error: Error
    init(error: Error) { self.error = error }
    func load() throws -> [String: ChatDraftBucket] { throw error }
    func save(_ buckets: [String: ChatDraftBucket]) throws { throw error }
}

/// One repository serializes all conversations, including completions for a departed conversation.
@MainActor @Observable final class ChatDraftRepository {
    static let shared: ChatDraftRepository = {
        if let durable = AppLocalStores.shared?.durable {
            return ChatDraftRepository(store: ChatDraftSQLiteStore(store: durable))
        }
        if let error = AppLocalStores.openError {
            return ChatDraftRepository(store: ChatDraftFailingStore(error: error))
        }
        return ChatDraftRepository(store: ChatDraftFileStore())
    }()
    /// Not observed: typing rewrites the active bucket on every keystroke. Recoverable drafts follow
    /// `inactiveRevision` and `activeScopes`, since only buckets no chat shows can be recovered.
    @ObservationIgnored private(set) var buckets: [String: ChatDraftBucket] = [:]
    private(set) var inactiveRevision: UInt64 = 0
    private(set) var error: String?
    var activeScopes: Set<String> = []
    @ObservationIgnored private let store: any ChatDraftPersistence
    @ObservationIgnored private var pending: Task<Void, Never>?
    @ObservationIgnored private var maximumWait: Task<Void, Never>?
    @ObservationIgnored private var loaded = false
    @ObservationIgnored private var migratedScopes: [String: String] = [:]
    /// How long a draft nobody edits is kept on disk.
    static let expiry: TimeInterval = 30 * 24 * 3600
    func migrate(_ source: String, to destination: String) { migratedScopes[source] = destination }
    func resolvedScope(_ key: String) -> String {
        var key = key
        while let next = migratedScopes[key] { key = next }
        return key
    }
    init(store: any ChatDraftPersistence) {
        self.store = store
        reload()
    }
    private func reload() {
        do {
            var restored = try store.load()
            let cutoff = Date().addingTimeInterval(-Self.expiry)
            for key in Array(restored.keys) {
                guard let bucket = restored[key] else { continue }
                // What a quit left (deliveries it did not see end, an edit's set-aside draft) and an older file's saved
                // drafts fold into the one draft, oldest first, so none is lost or doubled.
                var seen: Set<UUID> = []
                let parts = ([bucket.working] + bucket.saved + bucket.recovery.values + (bucket.aside.map { [$0] } ?? []))
                    .filter { !$0.isEmpty && seen.insert($0.revision).inserted }
                    .sorted { $0.modified < $1.modified }
                var folded = ChatDraftBucket()
                if let first = parts.first {
                    let draft = parts.dropFirst().reduce(first) { ChatDraft.merging($0, then: $1) }
                    // A draft nobody touched for `expiry` goes, and its conversation's entry with it.
                    if draft.modified >= cutoff { folded.working = draft }
                }
                restored[key] = folded.isEmpty ? nil : folded
            }
            inactiveRevision &+= 1
            for (key, bucket) in restored {
                if buckets[key] == nil { buckets[key] = bucket }
                else if !bucket.isEmpty {
                    // A failed initial read may leave a live editor with its own bucket for this conversation: keep
                    // what was read beside it, so its next save cannot erase it, until that chat takes it in
                    // (`takeRecovered`).
                    buckets["recovered:" + key] = bucket
                }
            }
            loaded = true; error = nil
        } catch { self.error = "Drafts could not be read: \(error.localizedDescription)" }
    }
    func put(_ bucket: ChatDraftBucket, at key: String, flush: Bool = false) {
        buckets[key] = bucket
        if !activeScopes.contains(key) { inactiveRevision &+= 1 }
        pending?.cancel()
        if flush { _ = self.flush() }
        else {
            // Continuous typing must not postpone durable storage indefinitely.
            if maximumWait == nil {
                maximumWait = Task { [weak self] in
                    do { try await Task.sleep(for: .seconds(2)) } catch { return }
                    _ = self?.flush()
                }
            }
            pending = Task { [weak self] in
                do { try await Task.sleep(for: .milliseconds(300)) } catch { return }
                _ = self?.flush()
            }
        }
    }
    @discardableResult func flush() -> Bool {
        pending?.cancel(); pending = nil
        maximumWait?.cancel(); maximumWait = nil
        if !loaded { reload() }
        guard loaded else { return false }
        do { try store.save(buckets); error = nil; return true }
        catch { self.error = "Drafts could not be saved: \(error.localizedDescription)"; return false }
    }
    /// What the disk held for `key` while its chat already had a draft (a first read that failed): taken once.
    func takeRecovered(_ key: String) -> ChatDraftBucket? {
        buckets.removeValue(forKey: "recovered:" + key)
    }
    func remove(_ key: String) {
        guard buckets.removeValue(forKey: key) != nil else { return }
        if !activeScopes.contains(key) { inactiveRevision &+= 1 }
    }
}

struct ChatDraftDelivery {
    let scope: String
    let id: UUID
    let draft: ChatDraft
}

/// A chat's draft: one, saved as it is typed, by conversation (`scope`), and following the tab into another
/// conversation. A send consumes it once delivery is accepted; a failed one puts its text back ahead of what was typed
/// since.
@MainActor @Observable final class ChatDraftCollection {
    let repository: ChatDraftRepository
    private(set) var scope: String
    private(set) var bucket: ChatDraftBucket {
        didSet {
            let next = ChatDraftShape(current)
            if next != shape { shape = next }
            editorDraft = current
            if !editorEditing { externalRevision &+= 1 }
        }
    }
    /// The current draft for its editor, unobserved: the editor's own keystrokes must not update it back.
    @ObservationIgnored private(set) var editorDraft = ChatDraft()
    /// Changes with every change to the draft except the editor's own (`edit(..., fromEditor: true)`).
    private(set) var externalRevision: UInt64 = 0
    @ObservationIgnored private var editorEditing = false
    /// What views decide from the current draft. Typing that leaves it unchanged re-renders only the editor.
    private(set) var shape = ChatDraftShape()
    private(set) var editorGeneration = System.uuid()
    /// Revisions `restore` already put back: two deliveries of one draft (a steer's) that both fail bring it once.
    @ObservationIgnored private var restored: Set<UUID> = []
    init(repository: ChatDraftRepository, provisional: String = System.uuid().uuidString) {
        self.repository = repository
        let initialScope = "provisional:" + provisional
        scope = initialScope
        bucket = repository.buckets[initialScope] ?? ChatDraftBucket()
        repository.activeScopes.insert(scope)
        shape = ChatDraftShape(current)
        editorDraft = current
    }
    var current: ChatDraft { bucket.working }
    func beginProvisional() {
        persist(flush: true); repository.activeScopes.remove(scope)
        scope = "provisional:" + System.uuid().uuidString; bucket = ChatDraftBucket()
        repository.activeScopes.insert(scope); editorGeneration = System.uuid()
    }
    /// Reattach an unidentified conversation only after discovery has verified
    /// the same remote process. Keep any text typed on the replacement surface.
    func resumeProvisional(_ key: String) {
        guard scope.hasPrefix("provisional:"), key.hasPrefix("provisional:"), key != scope,
              !repository.activeScopes.contains(key), var restored = repository.buckets[key] else { return }
        persist(flush: true)
        Self.carry(bucket, into: &restored)
        restored.recovery.merge(bucket.recovery) { existing, _ in existing }
        repository.migrate(scope, to: key)
        repository.remove(scope); repository.activeScopes.remove(scope)
        scope = key; bucket = restored; repository.activeScopes.insert(key)
        editorGeneration = System.uuid(); persist(flush: true)
    }

    func bind(host: String, agent: String, conversation: String) {
        // Encode components so user/host/conversation punctuation cannot collide.
        let key = [host, agent, conversation].map { Data($0.utf8).base64EncodedString() }.joined(separator: ":")
        guard key != scope else { return }
        persist(flush: true)
        var next = repository.buckets[key] ?? ChatDraftBucket()
        if scope.hasPrefix("provisional:") {
            // Identity discovery takes everything typed meanwhile, deliveries under way included.
            Self.carry(bucket, into: &next)
            next.recovery.merge(bucket.recovery) { existing, _ in existing }
            repository.migrate(scope, to: key)
            repository.remove(scope)
        } else {
            // Another conversation in this tab: the draft goes along, never left in one no chat shows. A draft being
            // delivered (a /clear or /fork that started this conversation, sent unconsumed) stays where it was sent,
            // to be consumed there when it answers; so do other deliveries under way.
            let delivering = Set(bucket.recovery.values.map(\.revision))
            var moving = bucket
            if delivering.contains(bucket.working.revision) { moving.working = ChatDraft() }
            if !moving.working.isEmpty || moving.aside != nil {
                Self.carry(moving, into: &next)
                var left = bucket
                if !moving.working.isEmpty { left.working = ChatDraft() }
                left.aside = nil
                if left.isEmpty { repository.remove(scope) } else { repository.put(left, at: scope) }
            }
        }
        repository.activeScopes.remove(scope); repository.activeScopes.insert(key)
        scope = key; bucket = next; editorGeneration = System.uuid(); persist(flush: true)
    }
    /// `from`'s draft (and set-aside draft) after `into`'s, which keeps its identity when it has text.
    private static func carry(_ from: ChatDraftBucket, into: inout ChatDraftBucket) {
        if !from.working.isEmpty {
            into.working = into.working.isEmpty ? from.working : ChatDraft.merging(into.working, then: from.working)
        }
        if let aside = from.aside { into.aside = into.aside.map { ChatDraft.merging($0, then: aside) } ?? aside }
    }
    func edit(text: String? = nil, multiline: Bool? = nil, selection: NSRange? = nil, fromEditor: Bool = false) {
        editorEditing = fromEditor
        defer { editorEditing = false }
        var record = current
        if let text, record.text != text {
            record.text = text
            record.modified = Date(); record.revision = System.uuid()
        }
        if let multiline { record.multiline = multiline }
        if let selection { record.selection = selection }
        guard record != current else { return }
        bucket.working = record
        persist()
    }
    /// Adds stored attachments to the current draft, up to `ChatAttachment.maximumCount`; false when some did not fit.
    @discardableResult func attach(_ attachments: [ChatAttachment]) -> Bool {
        attach(attachments, toDraft: current.id, scope: scope) ?? false
    }
    /// Adds stored attachments to the draft an upload started for: the current one, the one a queue edit set aside, or
    /// the conversation's the collection showed then. False when some did not fit; nil when that draft is gone (sent,
    /// discarded, or replaced by a restored one).
    func attach(_ attachments: [ChatAttachment], toDraft id: UUID, scope: String) -> Bool? {
        func add(_ record: inout ChatDraft) -> Bool {
            let room = max(0, ChatAttachment.maximumCount - record.attachments.count)
            let added = attachments.filter { item in !record.attachments.contains { $0.id == item.id } }
            guard !added.isEmpty else { return true }
            record.attachments += added.prefix(room)
            record.modified = Date(); record.revision = System.uuid()
            return added.count <= room
        }
        let key = repository.resolvedScope(scope)
        if key == self.scope {
            if bucket.working.id == id { let fitted = add(&bucket.working); persist(flush: true); return fitted }
            guard var aside = bucket.aside, aside.id == id else { return nil }
            let fitted = add(&aside); bucket.aside = aside; persist(flush: true); return fitted
        }
        guard var other = repository.buckets[key], other.working.id == id else { return nil }
        let fitted = add(&other.working)
        repository.put(other, at: key, flush: true)
        return fitted
    }
    /// Whether the draft `id` is still here: the current one, or the one set aside.
    func contains(_ id: UUID) -> Bool { bucket.working.id == id || bucket.aside?.id == id }
    func detach(_ id: String) {
        var record = current
        guard let index = record.attachments.firstIndex(where: { $0.id == id }) else { return }
        record.attachments.remove(at: index)
        record.modified = Date(); record.revision = System.uuid()
        bucket.working = record
        persist(flush: true)
    }
    /// Empties the draft (once sent, or set aside).
    func discard() {
        bucket.working = ChatDraft(); editorGeneration = System.uuid(); persist(flush: true)
    }
    /// A draft back in the composer (a failed send's, a queued message taken back to edit): the draft itself while
    /// the composer is empty, else its text ahead of what was typed since.
    func restore(_ record: ChatDraft) {
        if current.revision == record.revision || !restored.insert(record.revision).inserted { persist(flush: true); return }
        bucket.working = current.isEmpty ? record : ChatDraft.merging(record, then: current)
        editorGeneration = System.uuid()
        persist(flush: true)
    }
    /// The iPhone's queue edit: the draft out of the composer, kept on disk, until `bringBackAside`.
    func setAside() {
        guard !current.isEmpty else { return }
        bucket.aside = bucket.aside.map { ChatDraft.merging($0, then: current) } ?? current
        bucket.working = ChatDraft(); editorGeneration = System.uuid(); persist(flush: true)
    }
    /// The set-aside draft back, after whatever the composer holds.
    func bringBackAside() {
        guard let aside = bucket.aside else { return }
        bucket.aside = nil
        bucket.working = current.isEmpty ? aside : ChatDraft.merging(current, then: aside)
        editorGeneration = System.uuid(); persist(flush: true)
    }
    /// Persist before removing visible state. A failed write rejects acceptance.
    func prepareDelivery(consume: Bool) -> ChatDraftDelivery? {
        guard let delivery = prepareRecovery(current) else { return nil }
        if consume { consumeCurrent(delivery.draft) }
        persist(flush: true); return delivery
    }
    /// Native queue steering removes server-owned text before submitting it.
    /// Keep a durable recovery record without touching the composer's draft.
    func prepareRecovery(_ draft: ChatDraft) -> ChatDraftDelivery? {
        let delivery = ChatDraftDelivery(scope: scope, id: System.uuid(), draft: draft)
        bucket.recovery[delivery.id] = draft
        persist()
        guard repository.flush() else { bucket.recovery[delivery.id] = nil; persist(); return nil }
        return delivery
    }
    private func consumeCurrent(_ record: ChatDraft) {
        guard bucket.working.id == record.id && bucket.working.revision == record.revision else { return }
        bucket.working = ChatDraft(); editorGeneration = System.uuid()
    }
    func forgetDelivery(_ delivery: ChatDraftDelivery) {
        let key = repository.resolvedScope(delivery.scope)
        if key == scope { bucket.recovery[delivery.id] = nil; persist(flush: true) }
        else if var old = repository.buckets[key] { old.recovery[delivery.id] = nil; repository.put(old, at: key, flush: true) }
    }
    func finish(_ delivery: ChatDraftDelivery, success: Bool) {
        let deliveryScope = repository.resolvedScope(delivery.scope)
        if scope == deliveryScope {
            guard bucket.recovery.removeValue(forKey: delivery.id) != nil else { return }
            if success { consumeCurrent(delivery.draft); persist(flush: true) }
            else { restore(delivery.draft) }
        } else if var old = repository.buckets[deliveryScope] {
            guard old.recovery.removeValue(forKey: delivery.id) != nil else { return }
            if success, old.working.id == delivery.draft.id && old.working.revision == delivery.draft.revision { old.working = ChatDraft() }
            if old.isEmpty { repository.remove(deliveryScope) } else { repository.put(old, at: deliveryScope, flush: true) }
            // The tab went on to another conversation and its draft with it (a command that starts one, /clear or
            // /fork, moves its own text along before it answers): a success consumes it there, a failure comes back.
            if success { consumeCurrent(delivery.draft); persist(flush: true) } else { restore(delivery.draft) }
        }
    }
    func persist(flush: Bool = false) {
        if let disk = repository.takeRecovered(scope) {
            // The conversation's draft on disk, read only after this chat had typed one: ahead of it.
            if !disk.working.isEmpty {
                bucket.working = current.isEmpty ? disk.working : ChatDraft.merging(disk.working, then: current)
                editorGeneration = System.uuid()
            }
            bucket.recovery.merge(disk.recovery) { existing, _ in existing }
        }
        repository.put(bucket, at: scope, flush: flush)
    }
}

extension ChatDraft {
    /// `first`'s text, a blank line, then `then`'s, with both drafts' attachments (up to `ChatAttachment.maximumCount`),
    /// in `first`'s identity: one draft where two would otherwise compete (a failed send's back over newer typing).
    static func merging(_ first: ChatDraft, then second: ChatDraft) -> ChatDraft {
        var merged = first
        let texts = [first.text, second.text].filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        merged.text = texts.joined(separator: "\n\n")
        merged.attachments = Array((first.attachments + second.attachments.filter { item in !first.attachments.contains { $0.id == item.id } })
            .prefix(ChatAttachment.maximumCount))
        merged.multiline = first.multiline || second.multiline || merged.text.contains("\n")
        merged.selection = NSRange(location: (merged.text as NSString).length, length: 0)
        merged.title = nil
        merged.modified = max(first.modified, second.modified); merged.revision = System.uuid()
        return merged
    }
}

struct ChatDraftShape: Equatable {
    var isEmpty = true
    /// Anything besides whitespace.
    var hasText = false
    var multiline = false
    /// `AgentInput.isCommand`.
    var command = false
    var commandAllowsBusy = false
    /// A single word after "/", which `ChatSession.matchingCommands` completes.
    var commandPrefix: String?
    /// `ChatDraft.attachments` is not empty: the draft can be sent without text.
    var hasAttachments = false
    /// The draft's identity: uploads show on the draft they were started for.
    var id: UUID?

    init() {}
    init(_ draft: ChatDraft) {
        let text = draft.text
        hasAttachments = !draft.attachments.isEmpty
        id = draft.id
        isEmpty = text.isEmpty && !hasAttachments
        hasText = text.contains { !$0.isWhitespace }
        multiline = draft.multiline
        // A command is one line, in editor mode or not.
        command = AgentInput.isCommand(text, multiline: text.contains(where: \.isNewline))
        commandAllowsBusy = command && ChatCommand(text)?.allowsBusy == true
        commandPrefix = command && text.hasPrefix("/") && !text.contains(where: \.isWhitespace) ? text : nil
    }
}
