import DispatchCore
import XCTest
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

@MainActor final class ChatDraftTests: RecordedCase {
    private func collection(_ store: ChatDraftMemoryStore = ChatDraftMemoryStore()) -> ChatDraftCollection {
        ChatDraftCollection(repository: ChatDraftRepository(store: store))
    }
    /// A draft nobody edited for 30 days is gone at the next read; an older file's saved drafts fold into the one
    /// draft, oldest first, kept while any part of it is newer.
    func testUntouchedDraftsExpireAndSavedDraftsFoldIntoOne() throws {
        let store = ChatDraftMemoryStore(), old = Date().addingTimeInterval(-31 * 24 * 3600)
        var stale = ChatDraft(text: "old working"); stale.modified = old
        var kept = ChatDraft(text: "old saved"); kept.modified = old.addingTimeInterval(60)
        let recent = ChatDraft(text: "recent saved")
        store.buckets = [
            "gone": ChatDraftBucket(working: stale, saved: [kept], selected: kept.id),
            "mixed": ChatDraftBucket(working: stale, saved: [recent, kept], selected: kept.id),
        ]
        let repository = ChatDraftRepository(store: store)
        XCTAssertEqual(Set(repository.buckets.keys), ["mixed"])
        let mixed = try XCTUnwrap(repository.buckets["mixed"])
        XCTAssertEqual(mixed.working.text, "old working\n\nold saved\n\nrecent saved")
        XCTAssertTrue(mixed.working.multiline)
        XCTAssertTrue(mixed.saved.isEmpty); XCTAssertNil(mixed.selected)
    }

    /// One draft: its text, selection and editor mode are kept as typed, and come back with the conversation.
    func testTheDraftKeepsTextSelectionAndEditorMode() throws {
        let store = ChatDraftMemoryStore(), drafts = collection(store)
        drafts.bind(host: "ssh:stable-host", agent: "pi", conversation: "conversation")
        drafts.edit(text: "\nFirst 🧑🏽‍💻\nsecond", multiline: true, selection: NSRange(location: 2, length: 2))
        drafts.edit(text: "one line")
        XCTAssertTrue(drafts.current.multiline, "editor mode stays until it is left")
        drafts.persist(flush: true)
        let reopened = collection(store)
        reopened.bind(host: "ssh:stable-host", agent: "pi", conversation: "conversation")
        XCTAssertEqual(reopened.current.text, "one line"); XCTAssertTrue(reopened.current.multiline)
        XCTAssertEqual(reopened.current.selection, NSRange(location: 2, length: 2))
        reopened.discard()
        XCTAssertTrue(reopened.current.isEmpty); XCTAssertFalse(reopened.current.multiline, "a new draft starts out of editor mode")
    }

    /// The draft follows the tab: into the conversation discovery names, and into another the tab moves to (after
    /// that conversation's own draft), leaving none behind.
    func testTheDraftFollowsTheTabIntoAnotherConversation() throws {
        let repository = ChatDraftRepository(store: ChatDraftMemoryStore())
        let drafts = ChatDraftCollection(repository: repository)
        drafts.edit(text: "before identity")
        let provisional = drafts.scope
        drafts.bind(host: "local", agent: "codex", conversation: "one")
        XCTAssertNil(repository.buckets[provisional])
        XCTAssertEqual(drafts.current.text, "before identity")
        let one = drafts.scope
        drafts.bind(host: "local", agent: "codex", conversation: "two")
        XCTAssertEqual(drafts.current.text, "before identity", "it went along")
        XCTAssertNil(repository.buckets[one], "nothing left behind")
        let other = ChatDraftCollection(repository: repository)
        other.bind(host: "local", agent: "claude", conversation: "three"); other.edit(text: "three's own")
        other.bind(host: "local", agent: "claude", conversation: "elsewhere")
        other.discard(); other.persist(flush: true)
        drafts.bind(host: "local", agent: "claude", conversation: "three")
        XCTAssertEqual(drafts.current.text, "before identity", "an empty conversation takes the tab's draft")
        drafts.discard()
        drafts.bind(host: "local", agent: "codex", conversation: "two")
        XCTAssertTrue(drafts.current.isEmpty, "an empty draft carries nothing")
    }

    /// A failed send comes back ahead of what was typed since, once however often it fails; a send that fails after
    /// the tab moved on comes back there; a command sent without consuming the draft leaves later typing alone.
    func testFailedDeliveryComesBackAheadOfNewerTyping() throws {
        let drafts = collection()
        drafts.bind(host: "local", agent: "codex", conversation: "first")
        drafts.edit(text: "send this")
        let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        XCTAssertTrue(drafts.current.isEmpty)
        drafts.edit(text: "newer text")
        drafts.finish(delivery, success: false)
        XCTAssertEqual(drafts.current.text, "send this\n\nnewer text")
        drafts.finish(delivery, success: false)
        XCTAssertEqual(drafts.current.text, "send this\n\nnewer text", "A completion is idempotent")
        drafts.discard(); drafts.edit(text: "in the first")
        let next = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        drafts.bind(host: "local", agent: "codex", conversation: "second")
        drafts.edit(text: "second conversation")
        drafts.finish(next, success: false)
        XCTAssertEqual(drafts.current.text, "in the first\n\nsecond conversation")
        XCTAssertTrue(drafts.repository.buckets.values.allSatisfy { $0.recovery.isEmpty })
        drafts.discard(); drafts.edit(text: "/status")
        let command = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        drafts.edit(text: "edited during send")
        drafts.finish(command, success: true)
        XCTAssertEqual(drafts.current.text, "edited during send")
    }

    /// Two deliveries of one revision (a steer's) that both fail bring it back once; an unchanged draft adds nothing.
    func testRepeatedFailedDeliveriesRestoreOneRevision() throws {
        for switchConversation in [false, true] {
            let drafts = collection()
            drafts.bind(host: "local", agent: "codex", conversation: "first")
            drafts.edit(text: "Submitted version")
            let first = try XCTUnwrap(drafts.prepareDelivery(consume: false))
            let second = try XCTUnwrap(drafts.prepareDelivery(consume: false))
            drafts.edit(text: "Newer edit")
            if switchConversation { drafts.bind(host: "local", agent: "codex", conversation: "second") }
            drafts.finish(first, success: false)
            drafts.finish(second, success: false)
            XCTAssertEqual(drafts.current.text, "Submitted version\n\nNewer edit")
        }
        let drafts = collection()
        drafts.edit(text: "Unchanged")
        let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        drafts.finish(delivery, success: false)
        XCTAssertEqual(drafts.current.text, "Unchanged")
    }

    /// A send under way when discovery or a provisional reconnect moves the draft ends in the conversation it went
    /// to: its success leaves the new typing alone, its failure puts it back ahead.
    func testPendingDeliveryFollowsProvisionalReconnectAndDiscovery() throws {
        for consume in [false, true] {
            for success in [false, true] {
                let store = ChatDraftMemoryStore(), drafts = collection(store)
                drafts.bind(host: "local", agent: "codex", conversation: "known")
                drafts.edit(text: "Known working draft")
                drafts.beginProvisional()
                drafts.edit(text: "Retained provisional draft")
                let retained = drafts.scope
                drafts.beginProvisional()
                drafts.edit(text: "Submitted text")
                let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: consume))
                drafts.edit(text: "New typing")
                drafts.resumeProvisional(retained)
                drafts.bind(host: "local", agent: "codex", conversation: "known")
                let typed = "Known working draft\n\nRetained provisional draft\n\nNew typing"
                XCTAssertEqual(drafts.current.text, typed)
                drafts.finish(delivery, success: success)
                drafts.finish(delivery, success: success)
                XCTAssertEqual(drafts.current.text, success ? typed : "Submitted text\n\n" + typed)
                XCTAssertTrue(drafts.bucket.recovery.isEmpty)
                XCTAssertNil(drafts.repository.buckets[delivery.scope])
                let restarted = collection(store)
                restarted.bind(host: "local", agent: "codex", conversation: "known")
                XCTAssertEqual(restarted.current.text, drafts.current.text)
            }
        }
    }

    /// The iPhone's queue edit sets the draft aside, on disk, and brings it back after whatever the edit left.
    func testQueueEditSetsTheDraftAsideAndBringsItBack() throws {
        let store = ChatDraftMemoryStore(), drafts = collection(store)
        drafts.bind(host: "ios:phone", agent: "codex", conversation: "queue")
        drafts.edit(text: "half written")
        drafts.setAside()
        XCTAssertTrue(drafts.current.isEmpty)
        drafts.edit(text: "queued message, edited")
        drafts.discard(); drafts.bringBackAside()
        XCTAssertEqual(drafts.current.text, "half written")
        drafts.setAside(); drafts.edit(text: "kept edit")
        drafts.bringBackAside()
        XCTAssertEqual(drafts.current.text, "kept edit\n\nhalf written")
        drafts.discard(); drafts.edit(text: "aside at quit"); drafts.setAside(); drafts.persist(flush: true)
        let restarted = collection(store)
        restarted.bind(host: "ios:phone", agent: "codex", conversation: "queue")
        XCTAssertEqual(restarted.current.text, "aside at quit", "an edit the app quit in brings the draft back")
    }

    #if canImport(AppKit)
    func testStoredRoundTripAndRestartNeverQueuesSnapshots() throws {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let url = directory.appendingPathComponent("durable.sqlite")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        func store() throws -> ChatDraftSQLiteStore {
            ChatDraftSQLiteStore(store: try SQLiteKeyValueStore(url: url, disposable: false), legacyURL: nil)
        }
        let drafts = ChatDraftCollection(repository: ChatDraftRepository(store: try store()))
        drafts.bind(host: "local", agent: "codex", conversation: "same")
        drafts.edit(text: "in flight\nλ", selection: NSRange(location: 1, length: 3))
        _ = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        drafts.edit(text: "typing"); drafts.persist(flush: true)
        XCTAssertEqual((try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber)?.intValue, 0o600)
        let restarted = ChatSession(id: System.uuid(), draftRepository: ChatDraftRepository(store: try store()))
        restarted.sessionID = "same"
        // A delivery the quit did not see end comes back in the draft, never queued.
        XCTAssertEqual(restarted.draft, "in flight\nλ\n\ntyping")
        XCTAssertTrue(restarted.queuedMessages.isEmpty); XCTAssertNil(restarted.submissionID)
        restarted.drafts.persist(flush: true)
        let again = ChatSession(id: System.uuid(), draftRepository: ChatDraftRepository(store: try store())); again.sessionID = "same"
        XCTAssertEqual(again.draft, "in flight\nλ\n\ntyping")
    }
    #endif

    /// An older build's `drafts.json` moves into the store once, and goes.
    func testLegacyFileMovesIntoTheStoreOnce() throws {
        struct Legacy: Encodable { var version = 1; var buckets: [String: ChatDraftBucket] }
        let url = System.temporary.appendingPathComponent(System.uuid().uuidString + "-drafts.json")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: url) } }
        var bucket = ChatDraftBucket(); bucket.working.text = "from the old file"
        try JSONEncoder().encode(Legacy(buckets: ["scope": bucket])).write(to: url)
        let kv = try SQLiteKeyValueStore.inMemory(disposable: false)
        XCTAssertEqual(try ChatDraftSQLiteStore(store: kv, legacyURL: url).load()["scope"]?.working.text, "from the old file")
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
        XCTAssertEqual(try ChatDraftSQLiteStore(store: kv, legacyURL: url).load()["scope"]?.working.text, "from the old file")
    }

    func testRestartRecoversRepeatedPendingRevisionOnlyOnceAlongsideNewerEdit() throws {
        let store = ChatDraftMemoryStore()
        let drafts = collection(store)
        drafts.bind(host: "local", agent: "codex", conversation: "repeat-send")
        drafts.edit(text: "Submitted version")
        _ = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        _ = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        drafts.edit(text: "Newer edit"); drafts.persist(flush: true)
        let restarted = collection(store)
        restarted.bind(host: "local", agent: "codex", conversation: "repeat-send")
        XCTAssertEqual(restarted.current.text, "Submitted version\n\nNewer edit")
        restarted.persist(flush: true)
        let again = collection(store)
        again.bind(host: "local", agent: "codex", conversation: "repeat-send")
        XCTAssertEqual(again.current.text, restarted.current.text)
    }

    func testWriteFailurePreservesVisibleDraftAndCanRetry() throws {
        final class FailingStore: ChatDraftPersistence {
            var fail = true
            var writes = 0
            func load() throws -> [String: ChatDraftBucket] { [:] }
            func save(_ buckets: [String: ChatDraftBucket]) throws {
                writes += 1
                if fail { throw CocoaError(.fileWriteNoPermission) }
            }
        }
        let store = FailingStore()
        let actual = ChatDraftRepository(store: store), drafts = ChatDraftCollection(repository: actual)
        drafts.edit(text: "must survive")
        XCTAssertNil(drafts.prepareDelivery(consume: true)); XCTAssertEqual(drafts.current.text, "must survive")
        XCTAssertNotNil(actual.error)
        store.fail = false; XCTAssertTrue(actual.flush()); XCTAssertNil(actual.error)
        XCTAssertNotNil(drafts.prepareDelivery(consume: true))
    }
    func testContinuousTypingHasBoundedAutosaveDelay() async throws {
        let store = ChatDraftMemoryStore()
        let drafts = ChatDraftCollection(repository: ChatDraftRepository(store: store))
        // Never leave the 300ms idle interval required by the ordinary debounce.
        for index in 0..<26 {
            drafts.edit(text: "continuous typing \(index)")
            try await Task.sleep(for: .milliseconds(100))
        }
        let saved = try XCTUnwrap(store.buckets[drafts.scope]?.working.text)
        XCTAssertTrue(saved.hasPrefix("continuous typing "))
        XCTAssertGreaterThanOrEqual(Int(saved.split(separator: " ").last!)!, 15)
        drafts.persist(flush: true)
        XCTAssertEqual(store.buckets[drafts.scope]?.working.text, "continuous typing 25")
    }

    #if canImport(AppKit)
    func testDebounceAndCoordinatorClosureFlush() async throws {
        let store = ChatDraftMemoryStore(), closing = ChatDraftMemoryStore()
        let repo = ChatDraftRepository(store: store), chat = ChatCoordinator(enabled: true, draftRepository: ChatDraftRepository(store: closing))
        let drafts = ChatDraftCollection(repository: repo)
        drafts.edit(text: "a"); drafts.edit(text: "ab")
        XCTAssertTrue(store.buckets.isEmpty)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(store.buckets[drafts.scope]?.working.text, "ab")
        let session = chat.session(for: System.uuid()); session.sessionID = "close"; session.draft = "close immediately"
        XCTAssertNotEqual(closing.buckets[session.drafts.scope]?.working.text, "close immediately", "The debounce has not written yet")
        chat.close(session.id)
        XCTAssertEqual(closing.buckets[session.drafts.scope]?.working.text, "close immediately")
        let next = chat.session(for: System.uuid()); next.sessionID = "shutdown"; next.draft = "shutdown immediately"
        XCTAssertNotEqual(closing.buckets[next.drafts.scope]?.working.text, "shutdown immediately")
        chat.stop()
        XCTAssertEqual(closing.buckets[next.drafts.scope]?.working.text, "shutdown immediately")
    }
    #endif
}

extension ChatDraftTests {
    #if canImport(AppKit)
    func testProvisionalDeliveryMigratesAndCompletesInIdentifiedConversation() throws {
        let store = ChatDraftMemoryStore(), drafts = ChatDraftCollection(repository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        drafts.edit(text: "first message")
        let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        drafts.bind(host: "ssh:host", agent: "codex", conversation: "identified")
        XCTAssertEqual(drafts.bucket.recovery.count, 1)
        drafts.finish(delivery, success: false)
        XCTAssertEqual(drafts.current.text, "first message"); XCTAssertTrue(drafts.bucket.recovery.isEmpty)
        let session = ChatSession(id: System.uuid(), draftRepository: ChatDraftRepository(store: store))
        session.sessionID = "old"; session.draft = "old conversation"
        let old = session.drafts.scope
        session.sessionID = nil; session.draft = "before new identification"
        XCTAssertTrue(session.drafts.scope.hasPrefix("provisional:"))
        session.sessionID = "new"
        XCTAssertEqual(session.draft, "before new identification")
        XCTAssertEqual(store.buckets[old]?.working.text, "old conversation")
    }
    #endif
    func testSuccessfulCommandConsumesItsRevisionOnly() throws {
        let drafts = ChatDraftCollection(repository: ChatDraftRepository(store: ChatDraftMemoryStore()))
        drafts.edit(text: "/status")
        let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        drafts.finish(delivery, success: true)
        XCTAssertTrue(drafts.current.isEmpty, "the command sent is consumed")
        drafts.edit(text: "/status")
        let again = try XCTUnwrap(drafts.prepareDelivery(consume: false))
        drafts.edit(text: "next")
        drafts.finish(again, success: true)
        XCTAssertEqual(drafts.current.text, "next")
    }
    func testRetryAfterReadFailurePreservesDiskDraftsAlongsideNewTyping() throws {
        final class Store: ChatDraftPersistence {
            var readable = false
            var buckets: [String: ChatDraftBucket]
            init(_ buckets: [String: ChatDraftBucket]) { self.buckets = buckets }
            func load() throws -> [String: ChatDraftBucket] {
                guard readable else { throw NSError(domain: "temporarily-unreadable", code: 1) }
                return buckets
            }
            func save(_ buckets: [String: ChatDraftBucket]) throws { self.buckets = buckets }
        }
        let seed = collection()
        seed.bind(host: "local", agent: "codex", conversation: "existing")
        seed.edit(text: "Earlier working text"); seed.persist(flush: true)
        _ = try XCTUnwrap(seed.prepareDelivery(consume: true))
        seed.edit(text: "Newer disk working text"); seed.persist(flush: true)
        let store = Store(seed.repository.buckets)
        let repository = ChatDraftRepository(store: store)
        let drafts = ChatDraftCollection(repository: repository)
        drafts.bind(host: "local", agent: "codex", conversation: "existing")
        drafts.edit(text: "Typed while unavailable")
        store.readable = true
        drafts.persist(flush: true)
        XCTAssertNil(repository.error)
        // The disk's draft, read only now, comes in ahead of the typing at the next save.
        drafts.edit(text: "Continued typing"); drafts.persist(flush: true)
        let expected = "Earlier working text\n\nNewer disk working text\n\nContinued typing"
        XCTAssertEqual(drafts.current.text, expected)
        XCTAssertFalse(store.buckets.keys.contains { $0.hasPrefix("recovered:") })
        let restarted = ChatDraftCollection(repository: ChatDraftRepository(store: store))
        restarted.bind(host: "local", agent: "codex", conversation: "existing")
        XCTAssertEqual(restarted.current.text, expected)
        XCTAssertTrue(store.buckets.values.allSatisfy { $0.recovery.isEmpty })
    }

    func testUnreadableStoreIsNotOverwrittenByAnEmptyCollection() throws {
        let kv = try SQLiteKeyValueStore.inMemory(disposable: false)
        let malformed = Data("existing damaged recovery".utf8)
        try kv.save(malformed, namespace: LocalStores.Namespace.drafts, key: "damaged")
        let repository = ChatDraftRepository(store: ChatDraftSQLiteStore(store: kv, legacyURL: nil))
        let current = ChatDraftCollection(repository: repository)
        current.edit(text: "still editable"); current.persist(flush: true)
        XCTAssertNotNil(repository.error); XCTAssertEqual(current.current.text, "still editable")
        XCTAssertEqual(try kv.loadAll(namespace: LocalStores.Namespace.drafts), ["damaged": malformed])
    }
}

/// Attachments ride the draft (ChatDraft.attachments): stored with it, counted as content, restored with a failed send.
extension ChatDraftTests {
    private func attachment(_ name: String, kind: ChatAttachment.Kind = .image) -> ChatAttachment {
        ChatAttachment(name: name, kind: kind, size: 1_024,
                       path: "/home/example/.dispatch/attachments/0123456789abcdef0123456789abcdef/" + name,
                       thumbnail: kind == .image ? Data([0xFF, 0xD8, 0xFF]) : nil)
    }

    func testAttachmentsRoundTripAndDraftsWithoutThemStillDecode() throws {
        var draft = ChatDraft(text: "see the chart")
        draft.attachments = [attachment("chart.png"), attachment("notes.txt", kind: .file)]
        let decoded = try JSONDecoder().decode(ChatDraft.self, from: JSONEncoder().encode(draft))
        XCTAssertEqual(decoded, draft)
        XCTAssertEqual(decoded.attachments.first?.thumbnail, Data([0xFF, 0xD8, 0xFF]))

        // A draft saved before attachments existed has no key; one without attachments writes none either.
        let plain = ChatDraft(text: "older draft")
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(plain)) as? [String: Any])
        XCTAssertNil(object["attachments"])
        let old = try JSONDecoder().decode(ChatDraft.self, from: JSONSerialization.data(withJSONObject: object))
        XCTAssertEqual(old, plain)
        XCTAssertTrue(old.attachments.isEmpty)
    }

    func testAttachmentsAloneAreADraftWithinTheLimitAndDetach() {
        let drafts = collection()
        XCTAssertTrue(drafts.current.isEmpty)
        XCTAssertTrue(drafts.attach([attachment("deck.jpg")]))
        XCTAssertFalse(drafts.current.isEmpty, "Attachments alone can be sent")
        XCTAssertTrue(drafts.shape.hasAttachments)
        XCTAssertFalse(drafts.shape.isEmpty)
        XCTAssertFalse(drafts.shape.hasText)
        XCTAssertEqual(drafts.current.label, "deck.jpg")
        let first = drafts.current.attachments[0]
        XCTAssertTrue(drafts.attach([first]), "The same attachment is added once")
        XCTAssertEqual(drafts.current.attachments.count, 1)

        let more = (1...12).map { attachment("photo \($0).jpg") }
        XCTAssertFalse(drafts.attach(more), "Past the limit some did not fit")
        XCTAssertEqual(drafts.current.attachments.count, ChatAttachment.maximumCount)
        XCTAssertEqual(drafts.current.attachments.map(\.name), ["deck.jpg"] + more.prefix(9).map(\.name))

        drafts.detach(first.id)
        XCTAssertEqual(drafts.current.attachments.count, ChatAttachment.maximumCount - 1)
        XCTAssertFalse(drafts.current.attachments.contains { $0.id == first.id })
        drafts.edit(text: "typed later")
        XCTAssertEqual(drafts.current.attachments.count, ChatAttachment.maximumCount - 1, "Typing keeps them")
        drafts.discard()
        XCTAssertTrue(drafts.current.attachments.isEmpty)
        XCTAssertFalse(drafts.shape.hasAttachments)
    }

    /// An upload names the draft it was started for: it lands there while that draft is the current one, or in the
    /// conversation the collection showed before; a sent or discarded draft is nil.
    func testAttachToADraftByIdentity() throws {
        let store = ChatDraftMemoryStore()
        let drafts = collection(store)
        drafts.bind(host: "local", agent: "claude", conversation: "first")
        let scope = drafts.scope
        drafts.edit(text: "kept")
        let working = drafts.current.id
        XCTAssertEqual(drafts.attach([attachment("deck.png")], toDraft: working, scope: scope), true)
        XCTAssertEqual(drafts.current.attachments.map(\.name), ["deck.png"])
        XCTAssertTrue(drafts.shape.hasAttachments)
        XCTAssertEqual(drafts.shape.id, working)
        XCTAssertEqual(try store.load()[scope]?.working.attachments.count, 1, "Saved at once")

        // A send consumed it: an upload started for it lands nowhere.
        _ = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        XCTAssertNil(drafts.attach([attachment("late.png")], toDraft: working, scope: scope), "Gone")
        XCTAssertNil(drafts.attach([attachment("gone.png")], toDraft: System.uuid(), scope: drafts.scope))
        XCTAssertNil(drafts.attach([attachment("gone.png")], toDraft: working, scope: "unknown"))
        XCTAssertTrue(drafts.contains(drafts.current.id))
        XCTAssertFalse(drafts.contains(working))
    }

    func testFailedDeliveryRestoresTheAttachments() throws {
        let drafts = collection()
        drafts.bind(host: "local", agent: "claude", conversation: "with-attachments")
        drafts.edit(text: "compare these")
        drafts.attach([attachment("before.png"), attachment("after.png")])
        let sent = drafts.current.attachments
        let delivery = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        XCTAssertEqual(delivery.draft.attachments, sent)
        XCTAssertTrue(drafts.current.isEmpty, "Sending clears the composer, attachments too")
        drafts.finish(delivery, success: false)
        XCTAssertEqual(drafts.current.text, "compare these")
        XCTAssertEqual(drafts.current.attachments, sent)

        let again = try XCTUnwrap(drafts.prepareDelivery(consume: true))
        drafts.finish(again, success: true)
        XCTAssertTrue(drafts.current.isEmpty)
    }
}

extension ChatDraftTests {
    func testTypedLinesKeepTheModeAndNewDraftsStartOutOfIt() {
        let drafts = collection()
        drafts.edit(text: "first\nsecond")
        XCTAssertFalse(drafts.current.multiline, "a second line alone is no editor mode")
        drafts.edit(multiline: true); drafts.edit(text: "one line")
        XCTAssertTrue(drafts.current.multiline, "editor mode stays until it is left")
        XCTAssertTrue(ChatDraftShape(ChatDraft(text: "/compact", multiline: true)).command)
        XCTAssertFalse(ChatDraftShape(ChatDraft(text: "/compact\nnow")).command, "more than one line is text")

        drafts.discard()
        XCTAssertTrue(drafts.current.isEmpty)
        XCTAssertFalse(drafts.current.multiline, "a new draft starts out of editor mode")
    }
}
