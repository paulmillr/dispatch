import DispatchCore
import DispatchLink
import DispatchWire
import Foundation

/// One chat on its helper's chat part, for HelperChat (its tab's pane, on its workspace's route): the host's chat list
/// names the chat bound in the pane; chat.open sends its listing (state, queue, interactions) and its open records whole,
/// its sealed blocks on asking. Its commands are the chat part's; the chat views' models are built from its values.
@MainActor
final class ChatLink {
  let route: UInt64
  /// The pane whose bound chat this is; nil: a chat named directly (a side conversation).
  let pane: UInt16?
  /// What its objects are opened on; nil: the pane's chat, not found yet.
  private(set) var source: Source?
  var chat: UInt32? {
    guard case .chat(let chat)? = source else { return nil }
    return chat
  }
  private var objects: [AppHelper.Objects.Key] = []
  private let operations = ChatOperations()
  private var closed = false
  /// Instance-scoped route chat-list hub replacing process-global mutable dictionaries on `ChatLink`.
  @MainActor
  final class Hub {
    let registry = ChatListRegistry()
    var tracking: [UInt64: [Weak]] = [:]
    var holders: [UInt64: ChatLink] = [:]

    init() {}

    func reset() {
      holders.removeAll()
      tracking.removeAll()
      registry.reset()
    }
  }

  static let defaultHub = Hub()
  let hub: Hub
  /// The host's chat list's object (a pane's chat is found there). A route's holder (a link of no pane of its own:
  /// `share`) keeps one for all the route's pane links and list observers.
  private var list: AppHelper.Objects.Key?
  #if DEBUG
  /// Tests: each route's holder and the list it keeps (nil: none open yet).
  static var heldLists: [UInt64: AppHelper.Objects.Key?] { defaultHub.holders.mapValues(\.list) }
  /// Tests: each case starts with no route's list held or followed. A link an earlier case left alive and unclosed
  /// stays tracked and keeps its route's holder (and list) open, so when a case's list closes would depend on which
  /// cases ran before it in the process.
  static func resetShared() {
    defaultHub.reset()
  }
  #endif
  /// A holder's list open in flight: a link asking meanwhile waits for it.
  private var holding: Task<Void, any Error>?
  final class Weak { weak var link: ChatLink?; init(_ link: ChatLink) { self.link = link } }
  /// Its follow of the listed chat failed because the host's discovery had not completed: the next list tries again.
  private var undiscovered = false
  /// The host's list came and names no chat for the pane: a terminal without an agent, which has nothing to open.
  private(set) var unlisted = false
  /// `unlisted` changed.
  var listingChanged: (() -> Void)?
  private final class Watch {
    let epoch: UInt64
    let temporary: Bool
    var value: Result<Api.Notify, any Error>?
    var next: UInt64 = 0
    var waiters: [UInt64: AsyncThrowingStream<Api.Notify, any Error>.Continuation] = [:]
    var closing: Task<Void, Never>?
    /// The object's chat.open sent (or ended): its close goes only after it, or the helper hears the close first and refuses
    /// it ("does not own that object") while the open then opens it for good.
    var opened: Task<Void, Never>?
    init(epoch: UInt64, temporary: Bool = false) { self.epoch = epoch; self.temporary = temporary }
    func receive(_ result: Result<Api.Notify, any Error>) {
      value = result
      for waiter in waiters.values {
        switch result { case .success(let value): waiter.yield(value); case .failure(let error): waiter.finish(throwing: error) }
      }
      if case .failure = result { waiters.removeAll() }
    }
  }
  private var watches: [AppHelper.Objects.Key: Watch] = [:]
  /// No view shows this chat (`markBackground`), and what each followed object was last told (absent: nothing, so
  /// in front, as the helper takes an object it was told nothing of).
  private var background = false
  private var told: [AppHelper.Objects.Key: Bool] = [:]
  /// The last `chat.background` sent: the next waits for it, so the helper hears them in order.
  private var marking: Task<Void, Never>?
  /// The open in flight (`open`, `follow`); `reopen` waits for it to end (nil).
  private var opening: Watch? {
    didSet {
      guard opening == nil, !reopening.isEmpty else { return }
      let waiting = reopening
      reopening = []
      for waiter in waiting { waiter.resume() }
    }
  }
  private var reopening: [CheckedContinuation<Void, Never>] = []
  private var following: (source: Source, watch: Watch, rows: Watch)?
  private var value: Api.ChatValue?
  private var identified: (source: Source, epoch: UInt64)?
  private struct Target {
    let chat: UInt32
    let source: Source
    let epoch: UInt64
    let process: Api.ChatProcess?
    let session: String?
  }
  /// The chats it followed and their conversations, newest last: what an input naming its conversation addresses.
  private var followed: [(chat: UInt32, conversation: String)] = []
  private var listing: Api.ChatListing?
  private var records: [Api.ChatRecord]?
  /// The open records' root `records` go with (the helper sends a listing before the records it names: the waiting
  /// listing's `open`; nil: records that came with no listing waiting, ahead of theirs), and the value shown last while
  /// a listing waits for the records it names.
  private var root: [UInt8]?
  private var waiting: Api.ChatValue??
  /// The transcript generation shown last; a page of another one (the file replaced) is a first page again.
  private var generation: String?
  private var fresh = false
  /// An archived page's sealed blocks by their root, each read once (a block never changes): shown before its open
  /// records, the page whole.
  private var sealed: [[UInt8]: [Api.ChatRecord]] = [:]
  private var showing: Task<Void, Never>?
  private var shown = false
  private var published: [HelperChat.Record] = []
  /// The chat's blocks when `published` was, by root: more of them after these hold what was sealed since (`replace`).
  private var publishedBlocks: [[UInt8]] = []
  private var sealing: Task<Void, Never>?
  /// The most blocks read before the records go on (each a round trip, 16 KiB or a longer record): past them the newest
  /// page shows at once, and the history before it is read as the reader asks.
  private static let sealedAtMost = 8
  private var asked: Set<String> = []
  /// Idle waits for the output children named by its records, as upstream delivered their text inline.
  private var pendingIdle: Api.ChatValue?
  /// Tool outputs and diffs (chat.text files), by "output/record" and "diff/record/index": the newest text of each, and
  /// the objects open on them (nil: opening). Each new text shows the records again, filled.
  private var texts: [String: String] = [:]
  private var reading: [String: AppHelper.Objects.Key?] = [:]
  var receive: ((HelperChat.Event) -> Void)?
  var failed: ((any Error) -> Void)?

  init(route: UInt64, pane: UInt16?, chat: UInt32?, hub: Hub = ChatLink.defaultHub) {
    (self.route, self.pane, source, self.hub) = (route, pane, chat.map(Source.chat), hub)
  }

  /// An archived transcript's recent page, by the selector its archive gave (key, raw path, session: passed back as is).
  init(route: UInt64, transcript: Api.ChatKeyTranscript, hub: Hub = ChatLink.defaultHub) {
    (self.route, pane, source, self.hub) = (route, nil, .transcript(transcript), hub)
  }

  /// A chat by its id, or an archived transcript at one page (its `earlier`; nil: the recent page).
  enum Source: Hashable {
    case chat(UInt32)
    case transcript(Api.ChatKeyTranscript)

    func key(_ child: Api.ChatChild) -> Api.ChatKey {
      switch (self, child) {
      case (.transcript(var page), _):
        page.child = child
        return .transcript(page)
      case (.chat(let chat), .listing): return .chat(.init(chat: chat))
      case (.chat(let chat), .open): return .open(.init(chat: chat))
      case (.chat(let chat), .block(let b)): return .block(.init(chat: chat, index: b.index))
      case (.chat(let chat), .output(let o)): return .output(.init(chat: chat, record: o.record))
      case (.chat(let chat), .diff(let d)): return .diff(.init(chat: chat, record: d.record, document: d.document))
      case (.chat, .unknown): preconditionFailure("the app opens no child it does not know")
      }
    }

    /// The same transcript at the page before (`earlier`: a listing's cursor).
    func page(_ earlier: String) -> Source {
      guard case .transcript(var page) = self else { return self }
      page.earlier = earlier
      return .transcript(page)
    }
  }

  #if canImport(AppKit)
  /// The route a HelperChat endpoint's chat part is on; nil while its host's route is not open.
  static func route(_ endpoint: HelperWorkspace.Endpoint) -> UInt64? {
    endpoint == .local ? 0 : endpoint.connection.flatMap { id in AppHelper.routes.withLock { $0[id] } }
  }
  #endif

  /// chat.limits (019): the usage windows this chat's agent reports now; empty when it reports none. Of Antigravity's
  /// groups of models only Gemini's (`ChatLimitWindow.shows`).
  func limits() async throws -> [ChatLimitWindow] {
    #if DEBUG
    // A demo host's plan (0.1.9 Mobile/Chat/ChatDemo.swift chat.limits): the week at 83%, resetting in three days.
    if AppHelper.demoRoutes.contains(route) {
      return [ChatLimitWindow(name: "seven_day", used: 83, resets_at: System.date().timeIntervalSince1970 + 3 * 86_400 + 1_800)]
    }
    #endif
    guard let chat else { throw HelperFailure(code: "unavailable", message: "The chat is not open.") }
    return try await AppHelper.call(Api.Commands.ChatLimits.self, .init(chat: chat), route: route).windows
      .filter { ChatLimitWindow.shows(group: $0.group) }
      .map { ChatLimitWindow(name: $0.name, used: Int($0.used ?? 0), resets_at: TimeInterval($0.resetsAt ?? 0)) }
  }

  /// The harnesses `route`'s chat part can start, in the helper's order (chat.launches).
  static func launches(route: UInt64) async throws -> [Api.ChatLaunch] {
    #if DEBUG
    // A demo host's agents (0.1.9 Mobile/Chat/ChatDemo.swift launches.list).
    if AppHelper.demoRoutes.contains(route) {
      return [.init(key: "claude", label: "Claude Code", program: "claude"), .init(key: "codex", label: "Codex", program: "codex")]
    }
    #endif
    return try await AppHelper.call(Api.Commands.ChatLaunches.self, .init(), route: route).launches
  }

  /// chat.attachment.put on `route`: a private copy of a file for a message, in the host helper's attachment folder (as
  /// the old link's attachments.put answered it).
  /// `sent`: the share of the request written so far (ChatAttachmentUpload.sent).
  static func put(route: UInt64, name: String, bytes: Data,
                  sent: (@Sendable (Double) -> Void)? = nil) async throws -> HelperChat.StoredAttachment {
    let stored = try await AppHelper.call(Api.Commands.ChatAttachmentPut.self, .init(name: name, bytes: Array(bytes)), route: route, sent: sent)
    return .init(path: text(stored.path), name: stored.name, kind: stored.image ? "image" : "file", size: stored.size)
  }

  /// A stored attachment's bytes on `route`, read as any host file (files.read; the chat's grant reads its stored copies).
  static func bytes(route: UInt64, path: String) async throws -> Data {
    try await FilesLink.read(route, path: path, offset: 0, length: UInt64(ChatAttachment.limit)).data
  }

  /// chat.setup on `route`: a harness's hooks audited (`enabled` nil) or turned on or off, for the account or (`terminal`,
  /// a pane) for the agent running there, as the old installation result.
  static func setup(route: UInt64, key: String, enabled: Bool?, terminal: UInt64?) async throws -> HelperChat.Installation {
    let s = try await AppHelper.call(Api.Commands.ChatSetup.self, .init(harness: key, enabled: enabled, terminal: terminal.flatMap { UInt16(exactly: $0) }), route: route)
    let text = { (bytes: [UInt8]) in String(decoding: bytes, as: UTF8.self) }
    let edits = s.edits.map { HelperChat.Installation.Edit(path: text($0.path), before: $0.before.map { Data($0) }, after: $0.after.map { Data($0) }, backup: $0.backup.map(text)) }
    return .init(edits: edits, restart: s.restart, installed: s.installed, optional: s.optional, reload: s.reload, trust: s.trust, status: s.status.name)
  }

  /// The values of `key`, delivered here until closed.
  private func open(_ key: Api.ChatKey, watch: Watch? = nil, _ take: @escaping @MainActor @Sendable (Api.Notify) -> Void) async throws -> AppHelper.Objects.Key {
    try Task.checkCancellation()
    guard !closed else { throw LinkError.lost }
    let watch = watch ?? Watch(epoch: AppHelper.objects.epoch)
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    // The object is the app's own before its request is admitted, so the request can leave without coming back to the
    // main actor: a thread pushed with a tap has its `chat.open` on the way in the tap's turn, its build and layout after
    // (0.1.9's "chat.open leaves in the turn the session opens").
    guard watch.epoch == AppHelper.objects.epoch else { throw LinkError.lost }
    let object = AppHelper.objects.open(route: route) { [weak self] object, value in
      let receipt = Helper.Receipt.current
      DispatchQueue.main.async {
        MainActor.assumeIsolated {
          guard let self, self.objects.contains(object) else { return }
          guard let value else { self.watches[object]?.receive(.failure(LinkError.lost)); self.failed?(LinkError.lost); return }
          guard object.epoch == AppHelper.objects.epoch else { self.watches[object]?.receive(.failure(LinkError.lost)); return }
          let scope = AppReplay.Scope(consumer: "chat.receive", epoch: object.epoch, route: object.route, object: UInt64(object.id))
          AppReplay.apply(scope, receipt: receipt, enqueue: { DispatchQueue.main.async(execute: $0) }) { [weak self] in
            MainActor.assumeIsolated {
              guard let self, self.objects.contains(object), object.epoch == AppHelper.objects.epoch else { return }
              #if DEBUG
              // A held first page (tests: a slow transcript read) waits with its watch until `releasePages`.
              if case .open = key, Self.holdingPages, self.watches[object]?.value == nil {
                Self.heldPages.append { [weak self] in
                  guard let self, self.objects.contains(object), object.epoch == AppHelper.objects.epoch else { return }
                  take(value)
                  self.watches[object]?.receive(.success(value))
                }
                return
              }
              #endif
              #if DEBUG
              let started = Self.measuringLists ? ContinuousClock.now : nil
              #endif
              take(value)
              self.watches[object]?.receive(.success(value))
              #if DEBUG
              if let started, case .chat(.list(let state)) = value {
                Self.listsTaken.count += 1
                Self.listsTaken.time += ContinuousClock.now - started
                Self.listsTaken.objects[object.id, default: 0] += 1
                Self.listsTaken.last = state
              }
              #endif
            }
          }
        }
      }
    }
    objects.append(object)
    watches[object] = watch
    if case .list = key, !watch.temporary { list = object }
    let (route, id, epoch) = (self.route, object.id, object.epoch)
    // Sent (numbered) or ended: what the object's close waits for (`Watch.opened`).
    let (sent, mark) = AsyncStream<Void>.makeStream()
    watch.opened = Task { for await _ in sent {} }
    defer { mark.finish() }
    do {
      try await AppHelper.request(route: route, epoch: watch.epoch, isolation: nil) { @Sendable in
        try await AppHelper.call(Api.Commands.ChatOpen.self, .init(object: id, key: key), route: route, epoch: epoch,
                                 numbered: { _ in mark.finish() })
      }
    } catch {
      // The host did not open it: it leaves the table here, so `end` sends no close (as Mux's open).
      AppHelper.objects.close(object)
      end(object, error: error)
      throw error
    }
    return object
  }

  /// Opens the chat again after something changed what it reads (its agent's hooks were installed): after the open in
  /// flight, if any, has ended. That open may have read before the change, and `open(refresh:)` does nothing while one
  /// runs, so whether a reopen happened depended on which of the two the app handled first.
  func reopen() async throws {
    while !closed, opening != nil { await withCheckedContinuation { reopening.append($0) } }
    try await open(refresh: true)
  }

  func open(refresh: Bool = false) async throws {
    guard !closed, opening == nil, objects.isEmpty || refresh else { return }
    let watch = Watch(epoch: AppHelper.objects.epoch)
    opening = watch
    defer { if opening === watch { opening = nil } }
    if let source { return try await follow(source) }
    if pane != nil, !tracked { hub.tracking[route, default: []].append(Weak(self)) }
    // A list already there names its chat now; one this link opens names it when it comes (`listed`).
    if try await !Self.share(route: route, refresh: refresh, hub: hub) { named() }
  }

  /// Subscribes to the route's shared chat list (`chat.open` of `.list`) until cancelled or the link ends.
  /// Shares the route's holder with any pane links on `route` so only one `.list` object exists per route.
  static func watchList(route: UInt64, hub: Hub = ChatLink.defaultHub, _ receive: @escaping @MainActor @Sendable (Api.ChatList) -> Void) async {
    let (done, finish) = AsyncStream<Void>.makeStream()
    var delivered = false
    let id = hub.registry.addObserver(route: route, .init(
      receive: { list in delivered = true; receive(list) },
      lost: { finish.finish() }
    ))
    defer {
      hub.registry.removeObserver(route: route, id: id)
      _ = releaseHolderIfUnused(route: route, hub: hub)
    }
    do { _ = try await share(route: route, refresh: false, hub: hub) } catch { return }
    guard !Task.isCancelled else { return }
    if !delivered, let cached = hub.registry.cachedList(route: route, epoch: AppHelper.objects.epoch) {
      delivered = true
      receive(cached)
    }
    for await _ in done {}
  }

  /// The route's list, one for all its pane links and list observers, kept by the route's holder (made with the first,
  /// closed with the last: no link's close moves it): opened unless it is open on the current helper; a refresh opens a
  /// new one and ends the old. Every list that comes is each link's to follow (`listed`). Returns whether it was opened now.
  @discardableResult
  private static func share(route: UInt64, refresh: Bool, hub: Hub) async throws -> Bool {
    while true {
      try Task.checkCancellation()
      let holder = hub.holders[route] ?? ChatLink(route: route, pane: nil, chat: nil, hub: hub)
      hub.holders[route] = holder
      if let holding = holder.holding {
        try await holding.value
        if !refresh {
          if hub.holders[route] === holder, !holder.closed, let list = holder.list, list.epoch == AppHelper.objects.epoch { return false }
          continue
        }
        if hub.holders[route] !== holder || holder.closed { continue }
      }
      if !refresh, !holder.closed, let list = holder.list, list.epoch == AppHelper.objects.epoch { return false }
      let task = Task { try await holder.hold() }
      holder.holding = task
      defer { if holder.holding == task { holder.holding = nil } }
      try await task.value
      return true
    }
  }

  /// The holder's list, opened (again): the one it replaces ends.
  private func hold() async throws {
    let (route, replaced, hub) = (route, list, hub)
    failed = { [weak self] error in Self.listLost(route: route, holder: self, hub: hub, error: error) }
    _ = try await open(.list) { notify in
      guard case .chat(.list(let state)) = notify else { return }
      Self.listed(route: route, epoch: AppHelper.objects.epoch, hub: hub, state.list)
    }
    if let replaced, replaced != list { end(replaced) }
  }

  private static func listLost(route: UInt64, holder: ChatLink?, hub: Hub, error: any Error) {
    guard let holder, hub.holders[route] === holder else { return }
    hub.holders.removeValue(forKey: route)
    _ = holder.close()
    let links = (hub.tracking[route] ?? []).compactMap(\.link)
    for link in links { link.failed?(error) }
    hub.registry.markLost(route: route)
  }

  @discardableResult
  private static func releaseHolderIfUnused(route: UInt64, hub: Hub) -> [Task<Void, Never>] {
    hub.tracking[route]?.removeAll { $0.link == nil }
    let hasLinks = hub.tracking[route]?.isEmpty == false
    let hasObservers = hub.registry.hasObservers(route: route)
    guard !hasLinks, !hasObservers else { return [] }
    hub.tracking[route] = nil
    hub.registry.clearCachedList(route: route)
    guard let holder = hub.holders.removeValue(forKey: route) else { return [] }
    return holder.close()
  }

  /// A list of `route` came (nil: larger than the link carries): each pane's first row names its chat, and each pane
  /// link follows its chat when it appears or changes (one that waited for the host's discovery tries again).
  private static func listed(route: UInt64, epoch: UInt64, hub: Hub, _ list: Api.ChatList?) {
    let links = (hub.tracking[route] ?? []).compactMap(\.link)
    // A list the helper could not send cannot name a pane's chat: said, not waited on.
    guard let list else {
      hub.registry.update(route: route, epoch: epoch, list: nil) {
        for link in links { link.failed?(HelperFailure.tooLarge) }
      }
      return
    }
    hub.tracking[route] = hub.tracking[route]?.filter { $0.link != nil }
    hub.registry.update(route: route, epoch: epoch, list: list) {
      for link in links { link.named() }
    }
  }

  /// Whether it follows its pane's chat (`open` was asked).
  private var tracked: Bool { hub.tracking[route]?.contains { $0.link === self } == true }

  /// The chat the route's newest list names for the pane (nil: none, or a list of an earlier helper).
  private var paneChat: UInt32? {
    guard let pane else { return nil }
    return hub.registry.chatID(route: route, pane: pane, epoch: AppHelper.objects.epoch)
  }

  private func selected(_ chat: UInt32) -> Bool { paneChat == chat }

  /// Follows the chat the list names for its pane, unless it does already or is opening it.
  private func named() {
    guard !closed, tracked else { return }
    let named = paneChat
    let unlisted = named == nil && hub.registry.cachedList(route: route, epoch: AppHelper.objects.epoch) != nil
    if unlisted != self.unlisted {
      self.unlisted = unlisted
      listingChanged?()
    }
    guard let chat = named else { return }
    if chat == self.chat, !undiscovered {
      // Named again before another chat's open finished: that open is no longer wanted.
      if let pending = following, opening === pending.watch, pending.source != .chat(chat) {
        following = nil
        opening = nil
        for object in objects where watches[object] === pending.watch || watches[object] === pending.rows { end(object) }
      }
      return
    }
    if let pending = following, pending.source == .chat(chat), opening === pending.watch { return }
    undiscovered = false
    operations.run(owner: self) {
      guard self.selected(chat) else { return }
      do { try await self.follow(.chat(chat), requireSelected: true) } catch {
        // The host lists its chats once its discovery completed: a list after that names the chat again.
        if (error as? HelperFailure)?.message == "native chat discovery has not completed" { self.undiscovered = true; return }
        if !Task.isCancelled, self.selected(chat) { self.failed?(error) }
      }
    }
  }

  /// Its listing and open records (another chat in the pane replaces the one before).
  private func follow(_ source: Source, requireSelected: Bool = false) async throws {
    if let pending = following, pending.source == source, opening === pending.watch,
       pending.watch.epoch == AppHelper.objects.epoch {
      let state = try await wait(pending.watch, Self.listing)
      if state.listing != nil { _ = try await wait(pending.rows, Self.records) }
      try Task.checkCancellation()
      guard following?.watch === pending.watch, state.listing == nil || identified?.source == source else { throw CancellationError() }
      return
    }
    let watch = Watch(epoch: AppHelper.objects.epoch), rows = Watch(epoch: AppHelper.objects.epoch)
    let epoch = watch.epoch, previous = following
    let old = objects.filter { $0 != list && watches[$0]?.temporary != true }
    var header: Api.ChatListingState?, records: [Api.ChatRecord]?, committed = false
    following = (source, watch, rows)
    opening = watch
    defer { if opening === watch { opening = nil } }
    func listing(_ link: ChatLink, _ state: Api.ChatListingState) {
      guard let listing = state.listing else {
        link.identified = nil
        if link.pane != nil, case .chat = source { link.receive?(.exit) }
        return
      }
      let before = link.value
      (link.listing, link.value) = (listing, listing.value)
      link.identified = (source, epoch)
      if case .chat(let chat) = source {
        link.followed.removeAll { $0.chat == chat }
        link.followed.append((chat, listing.value.conversation ?? ""))
      }
      // The listing goes with the records it names, as it says the app shows the chat: while the held ones are not
      // those (a new conversation's history would show the previous one's records), it waits for them (`page`).
      if let root = link.root, root != listing.open {
        if case .none = link.waiting { link.waiting = .some(before) }
        return
      }
      link.root = listing.open
      link.publish(before: before)
    }
    func page(_ link: ChatLink, _ items: [Api.ChatRecord]) {
      let before = link.waiting ?? link.value, paired = link.waiting != nil
      (link.records, link.root, link.waiting) = (items, paired ? link.listing?.open : nil, nil)
      // A changed binding's history carries its records whole.
      if case .chat = source { link.fetch(items); if let value = link.value, Self.same(before, value) { link.replace() } }
      link.publish(before: before)
    }
    func commit(_ link: ChatLink) {
      guard !committed, !link.closed, link.following?.watch === watch, epoch == AppHelper.objects.epoch,
            let header, records != nil || header.listing == nil else { return }
      if case .chat(let chat) = source {
        // A follow the route's list asked for (`named`) needs that list to name the chat still; any other follow of a link
        // that follows the list (`tracked`) waits for it to name the chat too. A link opened on its chat (the phone's
        // conversations) has no list to ask.
        if requireSelected || (link.pane != nil && link.tracked) {
          guard link.selected(chat) else { return }
        }
      }
      committed = true
      for object in old { link.end(object) }
      link.showing?.cancel()
      if link.source != source || link.value?.owner != header.listing?.value.owner
          || link.value?.conversation != header.listing?.value.conversation
          || link.value?.transcript != header.listing?.value.transcript { link.texts = [:]; link.sealed = [:] }
      (link.source, link.value, link.listing, link.records, link.shown, link.published, link.reading) = (source, header.listing?.value, header.listing, records, false, [], [:])
      (link.root, link.waiting) = (header.listing?.open, nil)
      link.identified = nil
      if let records { link.fetch(records) }
      listing(link, header)
    }
    // 0.1.9's pending notice: a chat's state comes before its history page, which waits for the transcript's read.
    var pended = false
    func pend(_ link: ChatLink, _ state: Api.ChatListingState) {
      guard !pended, !committed, records == nil, case .chat = source, let listing = state.listing else { return }
      pended = true
      // Live from here on, as 0.1.9's: input goes to this chat while its page is read.
      (link.listing, link.value) = (listing, listing.value)
      link.identified = (source, epoch)
      if case .chat(let chat) = source {
        link.followed.removeAll { $0.chat == chat }
        link.followed.append((chat, listing.value.conversation ?? ""))
      }
      link.receive?(.history(Self.history(listing.value, pane: link.pane, records: [], earlier: nil, pending: true)))
    }
    func arrived(_ link: ChatLink, _ items: [Api.ChatRecord]) {
      records = items
      if committed { page(link, items) } else { commit(link) }
    }
    do {
      _ = try await open(source.key(.listing), watch: watch) { [weak self] notify in
        guard let self, !self.closed, epoch == AppHelper.objects.epoch,
              (committed ? self.source == source : self.following?.watch === watch),
              case .chat(.listing(let state)) = notify else { return }
        // A listing the helper replaced (larger than its link carries) has no value to show: the shown one stays and
        // the chat says why it stopped; before the first one, the wait below fails with it.
        if let listing = state.listing, Self.tooLarge(listing) {
          if committed { self.failed?(HelperFailure.tooLarge) }
          return
        }
        header = state
        if committed { listing(self, state) } else { commit(self); pend(self, state) }
      }
      _ = try await open(source.key(.open), watch: rows) { [weak self] notify in
        guard let self, !self.closed, epoch == AppHelper.objects.epoch,
              (committed ? self.source == source : self.following?.watch === watch) else { return }
        let items: [Api.ChatRecord]?
        do { items = try Self.records(notify) } catch {
          // Records gone while the listing still names the chat were too large to send; with the chat gone, the
          // listing's end already said so.
          if committed, self.identified != nil { self.failed?(error) }
          return
        }
        guard let items else { return }
        arrived(self, items)
      }
      let state = try await wait(watch, Self.listing)
      if state.listing != nil { _ = try await wait(rows, Self.records) }
      try Task.checkCancellation()
      guard committed else { throw CancellationError() }
      // The new objects start in front on the helper.
      mark()
    } catch {
      for object in objects where watches[object] === watch || watches[object] === rows { if let task = end(object) { await task.value } }
      if !committed, following?.watch === watch { following = previous }
      throw error
    }
  }

  /// The first listing with records is the chat's history; later values its state, queue and new interactions.
  /// An archived page: its records with its title and state, on each change; a failed read shows its error.
  private func publish(before: Api.ChatValue?) {
    if case .transcript? = source, let failure = listing.flatMap(Self.failure) { failed?(failure); return }
    guard let source, let value, let records else { return }
    guard case .chat(let chat) = source else {
      if !shown || listing?.generation != generation { fresh = true }
      (shown, generation) = (true, listing?.generation)
      return show(source)
    }
    // A binding that changed (its conversation became known, another agent process) is a new history, as the old app
    // reopened a terminal's chat when its agent changed.
    guard shown, Self.same(before, value) else {
      shown = true
      // As the old app: key = the agent's launch key (agentID), session = its conversation once known; before that the
      // binding is provisional (""), so its drafts and presentation stay its own, not every unnamed chat's with this number.
      published = converted(records)
      publishedBlocks = listing?.blocks ?? []
      receive?(.history(Self.history(value, pane: pane, records: converted(records), earlier: earlier, pending: false)))
      receive?(.queue(Self.queue(value), value.queueError.map { HelperFailure(code: "queue", message: $0) }))
      interactions(value)
      return
    }
    pendingIdle = nil
    if value.setup == nil {
      if !value.busy && (sealing != nil || keys(records, source).keys.contains(where: { texts[$0] == nil })) {
        pendingIdle = value
      } else { receive?(.state(Self.state(value))) }
    }
    if before?.queue != value.queue || before?.queueError != value.queueError { receive?(.queue(Self.queue(value), value.queueError.map { HelperFailure(code: "queue", message: $0) })) }
    interactions(value)
  }

  #if DEBUG
  /// A demo host's chat (the iPhone's simulator demo, DemoHelper): `value` and `records` as its chat.open would show them,
  /// with its queue and interactions; nothing is asked of a helper.
  func show(demo value: Api.ChatValue, records: [HelperChat.Record]) {
    if let pane { source = .chat(UInt32(pane)) }
    (self.value, shown, published) = (value, true, records)
    receive?(.history(Self.history(value, pane: pane, records: records, earlier: nil, pending: false)))
    receive?(.queue(Self.queue(value), nil))
    interactions(value)
  }

  /// A demo host's chat takes what is sent, answered, or stopped, as 0.1.9's demo peer wrote it (Mobile/Chat/ChatDemo.swift
  /// `interactions.answer`, `chat.send`, `chat.stop`); nil: not a demo host's.
  private func demo(sending text: String?) -> HelperChat.Sent? {
    guard AppHelper.demoRoutes.contains(route) else { return nil }
    if let text { echo(text) }
    return .init(written: true, may_have_sent: true, reason: nil)
  }

  private var echoes = 0

  /// `DISPATCH_MOBILE_CHAT_DEMO_ECHO=<seconds>`: a sent prompt comes back as the agent's records would (0.1.9
  /// Mobile/Chat/ChatDemo.swift `Peer.echo`): the user's message at once with the agent busy, its answer that many seconds
  /// later, six lines streamed a line every 40 ms, then the turn's end.
  private func echo(_ text: String) {
    guard shown, let seconds = System.environment("DISPATCH_MOBILE_CHAT_DEMO_ECHO"), let value else { return }
    echoes += 1
    let turn = "echo-\(echoes)", now = Int64(System.date().timeIntervalSince1970 * 1000), delay = Double(seconds) ?? 1.5
    func record(_ id: String, _ kind: String, text: String = "", time: Int64) -> HelperChat.Record? {
      let fields: [String: Any] = ["id": turn + ":" + id, "turn": turn, "kind": kind, "text": text, "title": "", "output": "",
                                   "blocks": [], "completed": true, "exit_code": NSNull(), "patch": NSNull(), "documents": [],
                                   "tool": NSNull(), "inline_reasoning": false, "time_ms": time]
      return (try? JSONSerialization.data(withJSONObject: fields)).flatMap { try? JSONDecoder().decode(HelperChat.Record.self, from: $0) }
    }
    let before = published
    var busy = value; busy.busy = true
    let asked = [record("started", "turn_started", time: now), record("user", "user", text: text, time: now)].compactMap { $0 }
    let lines = (1...6).map { "Line \($0) of the answer to “\(text)”: the guard keys on the event id." }
    Task { @MainActor [weak self] in
      try? await Task.sleep(for: .milliseconds(200))
      self?.show(demo: busy, records: before + asked)
      try? await Task.sleep(for: .seconds(delay))
      for count in 1...lines.count {
        let answer = record("answer", "assistant", text: lines.prefix(count).joined(separator: "\n\n"), time: now + 1_500)
        let ended = count == lines.count ? record("ended", "turn_ended", time: now + 1_500) : nil
        self?.show(demo: count == lines.count ? value : busy, records: before + asked + [answer, ended].compactMap { $0 })
        try? await Task.sleep(for: .milliseconds(40))
      }
    }
  }
  #endif

  /// A chat's history as the app takes it; `pending`: its state alone, the page still being read (0.1.9 history_pending).
  private static func history(_ value: Api.ChatValue, pane: UInt16?, records: [HelperChat.Record], earlier: String?,
                              pending: Bool) -> HelperChat.History {
    .init(terminal: UInt64(pane ?? 0), binding: binding(value), session: value.conversation ?? "", key: value.key,
          label: value.harness, commands: value.commands, native_queue: value.key == "codex", state: value.setup == nil ? state(value) : nil,
          state_error: value.setup.map { HelperFailure(code: "setup", message: $0) }, records: records, earlier: earlier,
          history_pending: pending)
  }

  #if DEBUG
  /// Tests (ChatEnergyBenchmarkTests' list cost) count, while `measuringLists`, the chat.list values the links took on
  /// the main actor: how many, their handling's time there, by object, and the newest (its size is the test's to read).
  static var measuringLists = false
  static var listsTaken = (count: 0, time: Duration.zero, objects: [UInt32: Int](), last: Api.ChatListState?.none)

  /// Tests hold each new subscription's first page, as a slow transcript read does, until `releasePages`.
  static var holdingPages = false
  private static var heldPages: [() -> Void] = []
  static func releasePages() {
    holdingPages = false
    let held = heldPages
    heldPages = []
    for page in held { page() }
  }
  #endif

  /// Whether two values bind the same history: its conversation, agent process, transcript and setup.
  private static func same(_ a: Api.ChatValue?, _ b: Api.ChatValue) -> Bool {
    a?.conversation == b.conversation && a?.process == b.process && a?.transcript == b.transcript && a?.setup == b.setup
  }

  /// Interaction events from the value's open interactions: each new one once, and one gone from them (answered,
  /// withdrawn, its prompt off the screen) again with no questions, as the instance says one is over.
  private func interactions(_ value: Api.ChatValue) {
    let open = Set(value.interactions.map(\.id))
    for id in asked.subtracting(open) {
      asked.remove(id)
      receive?(.interaction(.init(id: id, key: nil, approval: false, blocking: false, questions: [], turn: nil, record: nil)))
    }
    // One whose questions repeat an id is a broken or hostile helper's (an honest one refuses such a form): never asked,
    // since its answers are keyed by question id.
    for interaction in value.interactions where Set(interaction.questions.map(\.id)).count == interaction.questions.count
      && asked.insert(interaction.id).inserted {
      receive?(.interaction(Self.interaction(interaction)))
    }
  }

  /// The open records again, once shown: as they changed, or as a text they name was read. A block sealed since the last
  /// time took records out of them, the shown ones and any that came with the seal: it is read first, and the shown
  /// records go on from it. Without it the open records can share nothing with the shown ones, as another branch's do,
  /// and the chat would be cleared. `sealing` false: its block could not be read.
  private func replace(sealing reads: Bool = true) {
    guard shown, let records else { return }
    let blocks = listing?.blocks ?? []
    var sealedSince: [Api.ChatRecord] = []
    var earlier = earlier
    if reads, case .chat? = source, blocks.count > publishedBlocks.count, blocks.starts(with: publishedBlocks),
       blocks.count - publishedBlocks.count <= Self.sealedAtMost {
      let added = publishedBlocks.count..<blocks.count
      guard added.allSatisfy({ sealed[blocks[$0]] != nil }) else { return seal(added.map { ($0, blocks[$0]) }) }
      sealedSince = added.flatMap { sealed.removeValue(forKey: blocks[$0]) ?? [] }
      earlier = before(added.lowerBound)
    }
    let open = converted(records), next = converted(sealedSince) + open, previous = published
    (published, publishedBlocks) = (open, blocks)
    if previous.count <= next.count && zip(previous, next).allSatisfy({ $0.id == $1.id }) {
      let changed = next.enumerated().compactMap { index, record in
        previous.indices.contains(index) && previous[index] == record ? nil : record
      }
      if !changed.isEmpty { receive?(.records(changed)) }
    } else { receive?(.replacement(.init(records: next, earlier: earlier, state: nil, snapshot: nil))) }
  }

  /// Reads blocks the chat sealed since its records were shown, with their texts, then shows the records (`replace`); what
  /// comes meanwhile waits for them, so the records stay in order.
  private func seal(_ blocks: [(index: Int, root: [UInt8])]) {
    guard sealing == nil, let source else { return }
    let epoch = AppHelper.objects.epoch
    sealing = operations.run(owner: self) { [self] in
      var read = true
      do {
        for (index, root) in blocks where sealed[root] == nil {
          let records = try await first(source.key(.block(.init(index: UInt32(index)))), Self.records)
          // A text kept from before its record was final is read again.
          let final = Set(published.lazy.filter(\.completed).map(\.id))
          for name in keys(records.filter { !final.contains($0.id) }, source).keys { texts[name] = nil }
          await fill(records, source)
          sealed[root] = records
        }
      } catch { read = false }
      sealing = nil
      guard !closed, !Task.isCancelled, self.source == source, AppHelper.objects.epoch == epoch else { return }
      replace(sealing: read)
      releaseIdle()
    }
  }

  /// The idle state that waited for the records before it (`pendingIdle`), once they are shown whole.
  private func releaseIdle() {
    guard let idle = pendingIdle, idle == value, waiting == nil, sealing == nil, let source, let records,
          keys(records, source).keys.allSatisfy({ texts[$0] != nil }) else { return }
    pendingIdle = nil
    receive?(.state(Self.state(idle)))
  }

  /// An archived page shown whole once read, as one page (the old reader's): its sealed blocks (each read once, by its
  /// root), then its open records, with the texts they name; its title and state, and whether its read still catches
  /// up. Again, from what is read already, as its listing or records change. `.archive`, not `.replacement`: a
  /// replacement is a re-read of the shown conversation (an empty one changes nothing), while this page is the
  /// transcript's state (its first one, `initial`, sets whether it loads or was refused; a replaced file's first is
  /// initial again: its page replaces the shown one, which merging would keep).
  private func show(_ source: Source) {
    showing?.cancel()
    showing = operations.run(owner: self) { [self] in
      guard let listing, let open = records else { return }
      for (index, root) in listing.blocks.enumerated() where sealed[root] == nil {
        let block: [Api.ChatRecord]
        do { block = try await first(source.key(.block(.init(index: UInt32(index)))), Self.records) } catch {
          // A block the helper could not send (larger than its link carries) is said; a closed or ended read is not.
          if let failure = error as? HelperFailure, !Task.isCancelled, self.source == source { failed?(failure) }
          return
        }
        sealed[root] = block
      }
      let all = listing.blocks.compactMap { sealed[$0] }.flatMap { $0 } + open
      await fill(all, source)
      guard !Task.isCancelled, self.source == source else { return }
      let initial = fresh
      fresh = false
      // Pending is also a re-read catching up (a listing opened again); only one without the transcript's metadata
      // still awaits its creation.
      receive?(.archive(.init(records: converted(all), earlier: earlier, state: Self.state(listing.value),
                              snapshot: .init(awaiting_creation: listing.pending && listing.value.conversation == nil, initial: initial))))
    }
  }

  /// The outputs and diffs `records` name, by "output/record" and "diff/record/index", as `source`'s children.
  private func keys(_ records: [Api.ChatRecord], _ source: Source) -> [String: Api.ChatKey] {
    var keys: [String: Api.ChatKey] = [:]
    for r in records {
      if r.output != nil { keys["output/" + r.id] = source.key(.output(.init(record: r.id))) }
      for (index, document) in r.documents.enumerated() where document.diff != nil {
        keys["diff/\(r.id)/\(index)"] = source.key(.diff(.init(record: r.id, document: UInt32(index))))
      }
    }
    return keys
  }

  /// Reads once each text `records` name that is not read yet (final records: a text gone reads as empty).
  private func fill(_ records: [Api.ChatRecord], _ source: Source) async {
    let reads = keys(records, source).filter { texts[$0.key] == nil }.map { name, key in
      Task {
        let text = try? await first(key) { notify -> String?? in
          guard case .chat(.text(let state)) = notify else { return nil }
          return state.text
        }
        return (name, text)
      }
    }
    await withTaskCancellationHandler {
      for read in reads {
        let (name, text) = await read.value
        if let text { texts[name] = Self.shown(text ?? "") }
      }
    } onCancel: {
      for read in reads { read.cancel() }
    }
  }

  /// Keeps the outputs and diffs `records` name open while their record is among them (an open record's text changes
  /// with it); a record gone from them is sealed in a block, final: its texts close, their last text kept.
  private func fetch(_ records: [Api.ChatRecord]) {
    guard let source else { return }
    let keys = self.keys(records, source)
    for (name, object) in reading where keys[name] == nil {
      reading[name] = nil
      if let object { end(object) }
    }
    for (name, key) in keys where reading[name] == nil { read(name, key, source: source) }
  }

  /// Each text's latest read (`read`), numbered in the order asked.
  private var reads: [String: (number: Int, task: Task<Void, Never>)] = [:]
  private var readNumber = 0

  /// Opens a text a record names. A record can leave and come back while its text still opens: the new read waits for the
  /// one before it, which closes what it opened (it is no longer the latest), so the host sees a close, then an open, in
  /// whichever order the app handles that open's answer and the records. Without the wait, the earlier read could keep
  /// its object as the new one's (its answer handled after the new read began), and no close went out.
  private func read(_ name: String, _ key: Api.ChatKey, source: Source) {
    reading[name] = .some(nil)
    readNumber += 1
    let number = readNumber, previous = reads[name]?.task
    let task = operations.run(owner: self) { [self] in
      await previous?.value
      defer { if reads[name]?.number == number { reads[name] = nil } }
      let object = try? await open(key) { [weak self] notify in
        guard let self, self.source == source, case .chat(.text(let state)) = notify, let text = state.text else { return }
        self.texts[name] = Self.shown(text)
        self.replace()
        // Records and their text travel independently. Apply the filled records before releasing their idle state.
        self.releaseIdle()
      }
      guard let object else { return }
      // Its record (or its chat) went while it opened, or a later read took its place: it closes now.
      if self.source == source, reads[name]?.number == number, reading[name] == .some(nil) { reading[name] = object } else { end(object) }
    }
    reads[name] = (number, task)
  }

  /// The history before the shown records, as a page's `earlier`: a chat's newest sealed block first ("block:N"); an
  /// archived transcript's earlier page ("page:" + its listing's cursor), loaded whole.
  private var earlier: String? {
    guard let listing else { return nil }
    if case .transcript? = source { return listing.earlier.map { "page:" + $0 } }
    return before(listing.blocks.count)
  }

  private func before(_ index: Int) -> String? { index > 0 ? "block:" + String(index - 1) : nil }

  /// The page before `earlier`: a chat's sealed block ("block:N"); else a page whole, its blocks in order then its open
  /// records: an archived transcript's earlier one ("page:" + cursor) while it is of the shown page's generation, or
  /// (nil) the newest.
  func page(earlier: String?) async throws -> HelperChat.Page {
    guard let source else { return .init(records: [], earlier: nil, state: nil, snapshot: nil) }
    let epoch = AppHelper.objects.epoch
    if let earlier, earlier.hasPrefix("block:"), let index = Int(earlier.dropFirst(6)) {
      let records = try await first(source.key(.block(.init(index: UInt32(index)))), Self.records)
      await fill(records, source)
      return .init(records: converted(records), earlier: before(index), state: nil, snapshot: nil)
    }
    guard earlier?.hasPrefix("page:") != false else { return .init(records: [], earlier: nil, state: nil, snapshot: nil) }
    let page = earlier.map { source.page(String($0.dropFirst(5))) } ?? source
    let listing = try await first(page.key(.listing)) { notify -> Api.ChatListing? in
      guard case .chat(.listing(let state)) = notify, let listing = state.listing, !listing.pending || listing.error != nil else { return nil }
      return listing
    }
    func validate() throws {
      guard earlier == nil || !listing.invalidated && listing.generation == self.listing?.generation else {
        throw HelperFailure(code: "history", message: "The transcript was replaced: its earlier history is another file's.")
      }
    }
    try validate()
    if let failure = Self.failure(listing) { throw failure }
    var records: [Api.ChatRecord] = []
    for index in listing.blocks.indices { records += try await first(page.key(.block(.init(index: UInt32(index)))), Self.records) }
    records += try await first(page.key(.open), Self.records)
    await fill(records, page)
    if case .transcript = source {
      try Task.checkCancellation()
      guard !closed, self.source == source, AppHelper.objects.epoch == epoch else { throw LinkError.lost }
      try validate()
      if earlier == nil { self.listing = listing }
    }
    return .init(records: converted(records), earlier: listing.earlier.map { "page:" + $0 }, state: Self.state(listing.value), snapshot: nil)
  }

  /// The first value `pick` finds on `key`'s object, which closes then.
  private func first<T: Sendable>(_ key: Api.ChatKey, _ pick: @escaping @Sendable (Api.Notify) throws -> T?) async throws -> T {
    try await wait(Watch(epoch: AppHelper.objects.epoch, temporary: true), opening: key, pick)
  }

  /// The first value `pick` finds on `watch`; a value `pick` refuses (throws) fails the wait with its error.
  private func wait<T: Sendable>(_ watch: Watch, opening: Api.ChatKey? = nil, _ pick: @escaping @Sendable (Api.Notify) throws -> T?) async throws -> T {
    let (values, more) = AsyncThrowingStream<T, any Error>.makeStream()
    let task = operations.run(owner: self) { [weak self] in
      var object: AppHelper.Objects.Key?
      let id = watch.next
      watch.next += 1
      let (updates, continuation) = AsyncThrowingStream<Api.Notify, any Error>.makeStream(bufferingPolicy: .bufferingNewest(1))
      let result: Result<T, any Error>
      do {
        if let opening {
          guard let opened = try await self?.open(opening, watch: watch, { _ in }) else { throw CancellationError() }
          object = opened
        }
        try Task.checkCancellation()
        watch.waiters[id] = continuation
        if let value = watch.value { switch value { case .success(let value): continuation.yield(value); case .failure(let error): continuation.finish(throwing: error) } }
        var found: T?
        for try await update in updates { if let value = try pick(update) { found = value; break } }
        guard let found else { throw CancellationError() }
        result = .success(found)
      } catch { result = .failure(error) }
      watch.waiters.removeValue(forKey: id)
      if let object { self?.end(object) }
      switch result {
      case .success(let value): more.yield(value); more.finish()
      case .failure(let error): await watch.closing?.value; more.finish(throwing: error)
      }
    }
    return try await withTaskCancellationHandler {
      let result: Result<T, any Error>
      do {
        var iterator = values.makeAsyncIterator()
        guard let value = try await iterator.next() else { throw CancellationError() }
        result = .success(value)
      } catch { result = .failure(error) }
      task.cancel()
      await task.value
      return try result.get()
    } onCancel: { task.cancel() }
  }

  // MARK: values the helper replaced because they were larger than its link carries
  //
  // The helper never drops such a value: a listing gets its error, a text becomes the helper's sentence, records, a list
  // or a catalog arrive as absent. Each reads here as `HelperFailure.tooLarge`, never as an empty chat, a wait that
  // never ends, or the helper's sentence shown as a tool's output.

  /// The open records or a block a records value carries; absent records (larger than the link carries, or the chat
  /// gone) fail with `HelperFailure.tooLarge`, so a wait for them ends.
  nonisolated static func records(_ notify: Api.Notify) throws -> [Api.ChatRecord]? {
    guard case .chat(.records(let state)) = notify else { return nil }
    guard let records = state.records else { throw HelperFailure.tooLarge }
    return records.records
  }

  /// A listing state; one whose listing the helper replaced fails with `HelperFailure.tooLarge`.
  nonisolated static func listing(_ notify: Api.Notify) throws -> Api.ChatListingState? {
    guard case .chat(.listing(let state)) = notify else { return nil }
    if let listing = state.listing, tooLarge(listing) { throw HelperFailure.tooLarge }
    return state
  }

  /// The host's chat list; an absent one (an honest helper always has one) was too large to send.
  nonisolated static func list(_ notify: Api.Notify) throws -> Api.ChatList? {
    guard case .chat(.list(let state)) = notify else { return nil }
    guard let list = state.list else { throw HelperFailure.tooLarge }
    return list
  }

  /// A models or efforts menu; an absent one (the helper sends none before it has one) was too large to send.
  nonisolated static func catalog(_ notify: Api.Notify) throws -> Api.ChatCatalog? {
    guard case .chat(.catalog(let state)) = notify else { return nil }
    guard let catalog = state.catalog else { throw HelperFailure.tooLarge }
    return catalog
  }

  /// Whether the helper replaced this listing's value with its error because it was larger than its link carries.
  nonisolated static func tooLarge(_ listing: Api.ChatListing) -> Bool { listing.error.map(HelperFailure.isTooLarge) ?? false }

  /// What a listing's error says to the app: `HelperFailure.tooLarge` for one the helper replaced, else its words.
  nonisolated static func failure(_ listing: Api.ChatListing) -> HelperFailure? {
    guard let error = listing.error else { return nil }
    return HelperFailure.isTooLarge(error) ? .tooLarge : HelperFailure(code: "unavailable", message: error)
  }

  /// The sentence the helper sends in place of a tool's output or a diff larger than its link carries.
  nonisolated static let tooLargeText = "too_large: the value is larger than the link carries"

  /// A tool's output or a diff as the chat shows it: the helper's replacement reads as `HelperFailure.tooLarge`'s message.
  nonisolated static func shown(_ text: String) -> String { text.hasPrefix(tooLargeText) ? HelperFailure.tooLarge.message : text }

  @discardableResult
  private func end(_ object: AppHelper.Objects.Key, error: any Error = LinkError.lost) -> Task<Void, Never>? {
    let context = "chat object\(object.id) epoch\(object.epoch) route\(object.route) pane\(String(describing: pane)) list\(String(describing: list?.id)) temporary\(String(describing: watches[object]?.temporary)) closed\(closed) source\(String(describing: chat)) objects\(objects.prefix(4).map(\.id))"
    objects.removeAll { $0 == object }
    told[object] = nil
    if list == object { list = nil }
    guard let watch = watches.removeValue(forKey: object) else { return nil }
    watch.closing = AppHelper.release(object, Api.Commands.ChatClose.self, .init(object: object.id), route: route, context: context,
                                      after: watch.opened)
    watch.receive(.failure(error))
    return watch.closing
  }

  /// Whether no view shows this chat (upstream aa2ec15 MobileChatSession.markBackground, HelperClient.background): its
  /// followed listing and records objects are marked so on the helper (`chat.background`), which then holds their
  /// values for a paced batch while this connection paces (`chat.pace`, `HostSession.notificationPace`); it changes
  /// nothing while pacing is off (the default). Sent only when an object's mark changes, newly followed objects
  /// included, each request after the one before.
  func markBackground(_ background: Bool) {
    self.background = background
    mark()
  }

  private func mark() {
    guard !closed, let following else { return }
    for object in objects where watches[object] === following.watch || watches[object] === following.rows {
      guard object.epoch == AppHelper.objects.epoch, (told[object] ?? false) != background else { continue }
      told[object] = background
      let (route, id, epoch, background, previous) = (route, object.id, object.epoch, background, marking)
      marking = Task {
        await previous?.value
        // A failure (the link went, the object closed meanwhile) leaves nothing to undo: a mark ends with its object.
        try? await AppHelper.call(Api.Commands.ChatBackground.self, .init(object: id, background: background), route: route, epoch: epoch)
      }
    }
  }

  @discardableResult
  func close() -> [Task<Void, Never>] {
    closed = true
    hub.tracking[route]?.removeAll { $0.link === self || $0.link == nil }
    // The route's list goes with its last pane link or list observer.
    let shared = pane != nil ? Self.releaseHolderIfUnused(route: route, hub: hub) : []
    pendingIdle = nil
    identified = nil
    following = nil
    opening = nil
    var pending = operations.cancel(owner: self)
    for object in objects { if let task = end(object) { pending.append(task) } }
    (receive, failed, listingChanged) = (nil, nil, nil)
    pending += shared
    return pending
  }

  /// The chat a command goes to: a pane's input names its conversation (`session`), and goes to that conversation's
  /// chat (the helper refuses one whose binding moved on), never to another; one this link never followed has no chat
  /// to go to. A chat named directly (a side conversation, pane nil) is the chat itself.
  /// `target` for a message: what ends the search for its chat proves that nothing of it was sent.
  private func destination(_ session: String?) async throws -> Target {
    do { return try await target(session) } catch LinkError.lost { throw Self.unsent }
    // No chat was found to send it to (just after a reconnect, before the host's list names it).
    catch let failure as HelperFailure where failure.code == "unavailable" { throw ChatInputNotSent(failure) }
  }

  /// The link went before the command left: the agent has nothing of it, so it may go again.
  static var unsent: ChatInputNotSent {
    ChatInputNotSent(HelperFailure(code: "connection_closed", message: "The connection ended before this was sent."))
  }

  private func target(_ session: String?) async throws -> Target {
    try Task.checkCancellation()
    guard !closed else { throw LinkError.lost }
    let epoch = AppHelper.objects.epoch
    var selected: UInt32?
    if chat == nil, pane != nil {
      if objects.isEmpty { try await open() }
      var listed = paneChat
      if listed == nil { listed = try await first(.list, Self.list).chats.first(where: { $0.terminal == self.pane })?.chat }
      guard let named = listed else { throw HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.") }
      guard !closed, AppHelper.objects.epoch == epoch else { throw LinkError.lost }
      selected = named
      if chat != named { try await follow(.chat(named)) }
    }
    if identified == nil, let following, following.source == source, following.watch.epoch == epoch {
      let state = try await wait(following.watch, Self.listing)
      guard let listing = state.listing else {
        throw HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.")
      }
      guard listing.value.conversation == value?.conversation, listing.value.process == value?.process else {
        throw HelperFailure(code: "destination_changed", message: "The agent conversation changed.")
      }
    }
    guard !closed else { throw LinkError.lost }
    guard let bound = chat, let source, let identified, let value,
      identified.source == source, identified.epoch == epoch, AppHelper.objects.epoch == epoch
    else { throw HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.") }
    guard selected == nil || selected == bound else { throw HelperFailure(code: "destination_changed", message: "The agent conversation changed.") }
    let named: UInt32
    if pane != nil, let session {
      guard let followed = followed.last(where: { $0.conversation == session }) else {
        throw HelperFailure(code: "destination_changed", message: "The agent conversation changed.")
      }
      named = followed.chat
    } else { named = bound }
    return Target(chat: named, source: source, epoch: epoch, process: value.process, session: value.conversation)
  }

  private func run<C: Api.Call>(_ command: C.Type, _ params: C.Params, target: Target) async throws -> C.Result where C.Params: Sendable, C.Result: Sendable {
    try Task.checkCancellation()
    guard !closed else { throw LinkError.lost }
    guard source == target.source, identified?.source == target.source, identified?.epoch == target.epoch,
      AppHelper.objects.epoch == target.epoch, value?.conversation == target.session, value?.process == target.process
    else { throw HelperFailure(code: "destination_changed", message: "The agent conversation changed.") }
    return try await AppHelper.call(command, params, route: route, epoch: target.epoch)
  }

  func send(_ text: String, mode: Api.ChatMode, attachments: [String]?, session: String?) async throws -> HelperChat.Sent {
    #if DEBUG
    if let sent = demo(sending: text) { return sent }
    #endif
    let target = try await self.destination(session)
    return try await run(Api.Commands.ChatSend.self, .init(chat: target.chat, text: text, mode: mode,
                                                           attachments: (attachments ?? []).map { Array($0.utf8) }), target: target)
  }

  func stop(session: String?) async throws -> HelperChat.Sent {
    #if DEBUG
    if let sent = demo(sending: nil) { return sent }
    #endif
    let target = try await self.target(session)
    return try await run(Api.Commands.ChatStop.self, .init(chat: target.chat), target: target)
  }

  /// A composer command; a refusal the harness displayed (rejected: nothing was accepted) fails with command_arguments,
  /// on which the app keeps the draft and starts no work.
  func command(_ text: String, session: String?) async throws -> HelperChat.Outcome {
    let target = try await self.destination(session)
    let outcome = try await run(Api.Commands.ChatCommand.self, .init(chat: target.chat, text: text), target: target)
    if case .result(let r) = outcome, r.rejected { throw HelperFailure(code: "command_arguments", message: r.text) }
    return outcome
  }

  /// The chat's binding and state, read now (chat.get: the harness is asked; its value comes as the listing push before
  /// the answer).
  func refresh(session: String?) async throws -> (binding: HelperChat.Binding, state: HelperChat.State) {
    let target = try await self.target(session)
    try await run(Api.Commands.ChatGet.self, .init(chat: target.chat), target: target)
    guard let value else { throw HelperFailure(code: "unavailable", message: "The chat sent no state.") }
    return (Self.binding(value), Self.state(value))
  }

  func modelMenu(route: HelperChat.Route, model: String? = nil) async throws -> HelperChat.Menu {
    try await HelperChat.ModelTransport.menu(route: route, model: model) { _, input in
      if let model = input.model { return try await self.settings(model: model) }
      return try await self.models()
    }
  }

  /// The models menu.
  func models() async throws -> HelperChat.Menu {
    let catalog = try await self.catalog()
    return .init(choices: catalog.models.map { Self.choice($0.choice) }, current: value?.model, default: catalog.default)
  }

  /// A model's own menu: its efforts, the default and current.
  func settings(model: String?) async throws -> HelperChat.Menu {
    let catalog = try await self.catalog(model: model)
    return .init(choices: catalog.efforts.map(Self.choice), current: catalog.current, default: catalog.default)
  }

  func choose(model: String, effort: String?, session: String?) async throws -> HelperChat.Sent {
    let target = try await self.target(session)
    return try await run(Api.Commands.ChatModel.self, .init(chat: target.chat, model: model, effort: effort), target: target)
  }

  /// An interaction's answers; none (every question skipped) dismisses it.
  func answer(_ interaction: String, answers: [String: HelperChat.Answer], session: String?) async throws -> HelperChat.Sent {
    #if DEBUG
    if let sent = demo(sending: nil) { return sent }
    #endif
    let target = try await self.target(session)
    return try await run(Api.Commands.ChatAnswer.self, .init(chat: target.chat, interaction: interaction, answers: Self.answerInput(answers)), target: target)
  }

  // Answers are keyed by question id. Give their wire array a stable order across live and replay processes.
  static func answerInput(_ answers: [String: HelperChat.Answer]) -> [Api.ChatAnswer] {
    answers.sorted { $0.key < $1.key }.map { question, answer -> Api.ChatAnswer in
      let reply: Api.ChatReply = switch answer {
      case .options(let indices): .options(.init(indices: indices.map { UInt16(clamping: $0) }))
      case .text(let text): .text(.init(text: text))
      case .skip: .skip
      }
      return Api.ChatAnswer(question: question, reply: reply)
    }
  }

  func queue(_ text: String, mode: Api.ChatMode, command: Bool, attachments: [String]?, session: String?) async throws -> HelperChat.Queued {
    let target = try await self.destination(session)
    return Self.queued(try await run(Api.Commands.ChatQueueAdd.self, .init(chat: target.chat, text: text, mode: mode, command: command,
                                                                      attachments: (attachments ?? []).map { Array($0.utf8) }), target: target))
  }

  func hold(_ held: Bool, session: String?) async throws {
    let target = try await self.target(session)
    try await run(Api.Commands.ChatQueueHold.self, .init(chat: target.chat, held: held), target: target)
  }

  /// A queued row's new text; nil removes it.
  func edit(_ item: String, revision: UInt64, text: String?, session: String?) async throws {
    let target = try await self.target(session)
    try await run(Api.Commands.ChatQueueEdit.self, .init(chat: target.chat, item: item, revision: revision, text: text), target: target)
  }

  /// The queue as the chat's newest value has it.
  var queued: [HelperChat.Queued] { value.map(Self.queue) ?? [] }

  func resume(session: String?) async throws {
    let target = try await self.target(session)
    try await run(Api.Commands.ChatQueueResume.self, .init(chat: target.chat), target: target)
  }

  func order(_ items: [String], session: String?) async throws {
    let target = try await self.target(session)
    try await run(Api.Commands.ChatQueueOrder.self, .init(chat: target.chat, items: items), target: target)
  }

  func start(_ item: String, revision: UInt64, mode: Api.ChatMode, session: String?) async throws -> HelperChat.Sent {
    let target = try await self.destination(session)
    return try await run(Api.Commands.ChatQueueSend.self, .init(chat: target.chat, item: item, revision: revision, mode: mode), target: target)
  }

  /// A tool record of the open chat with its whole output.
  func tool(_ id: String) async throws -> HelperChat.Record {
    let chat = try await target(nil).chat
    guard let record = records?.first(where: { $0.id == id }) else {
      throw HelperFailure(code: "unavailable", message: "This tool record is no longer in the open chat.")
    }
    if record.output != nil {
      let text = try await first(.output(.init(chat: chat, record: record.id))) { notify -> String?? in
        guard case .chat(.text(let state)) = notify else { return nil }
        return state.text
      }
      guard let text else { throw HelperFailure(code: "unavailable", message: "This tool output is no longer available.") }
      texts["output/" + record.id] = Self.shown(text)
    }
    return self.record(record)
  }

  func closeSide(chat: UInt32? = nil) async throws {
    #if DEBUG
    if AppHelper.demoRoutes.contains(route) { return }
    #endif
    if let chat {
      try await AppHelper.call(Api.Commands.ChatSideClose.self, .init(chat: chat), route: route)
    } else {
      let target = try await self.target(nil)
      try await run(Api.Commands.ChatSideClose.self, .init(chat: target.chat), target: target)
    }
  }

  /// A side question: its answer is a chat of its own.
  func side(question: String, readOnly: Bool) async throws -> UInt32 {
    #if DEBUG
    // A demo host's side conversation (0.1.9 Mobile/Chat/ChatDemo.swift chat.side): its own chat, shown in process.
    if AppHelper.demoRoutes.contains(route) { return AppHelper.demoSide }
    #endif
    guard let chat else { throw HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.") }
    return try await AppHelper.call(Api.Commands.ChatSide.self, .init(chat: chat, question: question, readOnly: readOnly), route: route).chat
  }

  /// The models menu, or `model`'s efforts menu; a menu the harness could not read fails.
  private func catalog(model: String? = nil) async throws -> Api.ChatCatalog {
    guard let chat else { throw HelperFailure(code: "unavailable", message: "No chat is bound in this terminal yet.") }
    let catalog = try await first(.catalog(.init(chat: chat, model: model)), Self.catalog)
    if let error = catalog.error { throw HelperFailure(code: "unavailable", message: error) }
    return catalog
  }

  // MARK: the chat views' models, from the part's values

  nonisolated static func text(_ bytes: [UInt8]) -> String { String(decoding: bytes, as: UTF8.self) }

  /// The agent's binding: its conversation once known (before that provisional, ""), its process on this Mac or a host.
  nonisolated static func binding(_ v: Api.ChatValue) -> HelperChat.Binding {
    .init(session: v.conversation ?? "", transcript: v.transcript.flatMap { String(bytes: $0, encoding: .utf8) }, pid: v.process.map { UInt64($0.pid) }, start: v.process?.start,
          executable: v.process?.executable)
  }

  nonisolated static func state(_ v: Api.ChatValue) -> HelperChat.State {
    // The app names fast by its service tier (Codex's "priority").
    .init(version: v.version, busy: v.busy, activity: v.activity, model: v.model, model_label: v.modelLabel, effort: v.effort,
          usage: v.usage, goal: v.goal, draft: v.draft, attention: v.attention, leaf: v.leaf, dialog: v.dialog, title: v.title,
          compacting: v.compacting, service_tier: v.fast ? "priority" : nil, mode: v.mode,
          agents: v.subagents.isEmpty ? v.agents.map { HelperChat.Agent(id: $0, kind: $0) }
            : v.subagents.map { HelperChat.Agent(id: $0.id, kind: $0.kind, name: $0.name, tokens: $0.tokens, started_ms: $0.startedMs) },
          shells: v.shells.isEmpty ? nil : v.shells)
  }

  nonisolated static func choice(_ c: Api.ChatChoice) -> HelperChat.Choice { .init(id: c.id, label: c.label, detail: c.detail) }

  nonisolated static func blocks(_ content: [Api.ChatContent]) -> [HelperChat.Block] {
    content.compactMap { block -> HelperChat.Block? in
      switch block {
      case .code(let c): .init(kind: "code", language: c.language, text: c.text, path: nil)
      case .markdown(let m): .init(kind: "markdown", language: nil, text: m.text, path: nil)
      case .attachment(let a): .init(kind: "attachment", language: nil, text: nil, path: text(a.path))
      // A message's attachment.
      case .file(let f): .init(kind: f.image ? "image" : "file", language: nil, text: f.name, path: f.path.map(text))
      default: nil
      }
    }
  }

  func converted(_ records: [Api.ChatRecord]) -> [HelperChat.Record] { records.map(record) }

  /// A record, its tool output and diffs as read so far (files of the chat part: chat.text).
  func record(_ r: Api.ChatRecord) -> HelperChat.Record {
    let documents = r.documents.enumerated().map { index, d in
      HelperChat.Document(path: Self.text(d.path), kind: d.change?.name, diff: texts["diff/\(r.id)/\(index)"] ?? "", workdir: d.workdir.map(Self.text))
    }
    return .init(id: r.id, turn: r.turn, kind: r.kind.name ?? "notice", text: r.text, title: r.title, output: texts["output/" + r.id] ?? "",
                 blocks: Self.blocks(r.content), completed: r.completed, exit_code: r.exitCode, patch: r.patch?.name, time_ms: r.timeMs,
                 documents: documents, tool: r.tool.map(tool), inline_reasoning: r.inlineReasoning, activity_ms: r.activityMs)
  }

  /// A count of a file's lines a host says (a patch's additions, a read's lines): no file has more than Int32.max, so
  /// sums and line numbers built on it never overflow.
  nonisolated static func lines(_ count: UInt64) -> Int { Int(min(count, UInt64(Int32.max))) }

  func tool(_ t: Api.ChatTool) -> HelperChat.Tool {
    typealias Selection = HelperChat.Tool.Read.Selection
    let read = t.read.map { read -> HelperChat.Tool.Read in
      let selection: Selection = switch read.selection {
      case .lines(let l): .init(kind: "lines", start: Self.lines(l.start), end: Self.lines(l.end), count: nil)
      case .first(let f): .init(kind: "first", start: nil, end: nil, count: Self.lines(f.count))
      case .last(let l): .init(kind: "last", start: nil, end: nil, count: Self.lines(l.count))
      default: .init(kind: "all", start: nil, end: nil, count: nil)
      }
      return .init(path: Self.text(read.path), selection: selection, source: read.source)
    }
    return .init(kind: t.kind, title: t.title, symbol: t.symbol, summary: t.summary, input: t.input, language: t.language,
                 directory: t.directory.map(Self.text), failed: t.failed, read: read,
                 search: t.search.map { .init(pattern: $0.pattern, paths: $0.paths, filters: $0.filters, standard_input: $0.standardInput) },
                 shell: t.shell.map { .init(command: $0.command, kind: $0.kind, swift_tests: $0.swiftTests) },
                 children: t.children.map(record), orchestration: t.orchestration, patch: t.patch, confirmed_result: t.confirmedResult,
                 additions: Self.lines(t.additions), deletions: Self.lines(t.deletions))
  }

  /// The most queued messages the apps take from one chat value: far past a helper's own queue (50) or an agent's,
  /// so that a host's queue of hundreds of thousands never reaches the views, which match each row against the last.
  nonisolated static let queueLimit = 1_000

  /// A chat value's queue as the apps show it: at most `queueLimit` rows, the first ones.
  nonisolated static func queue(_ value: Api.ChatValue) -> [HelperChat.Queued] { value.queue.prefix(queueLimit).map(queued) }

  nonisolated static func queued(_ q: Api.ChatQueued) -> HelperChat.Queued {
    let preview = q.preview.map { p -> HelperChat.Queued.Preview in
      switch p {
      case .text(let t): .init(kind: "text", text: t.text, type: nil)
      case .attachment(let a): .init(kind: "attachment", text: nil, type: a.kind)
      default: .init(kind: "text", text: "", type: nil)
      }
    }
    return .init(id: q.id, mode: q.mode.name ?? "prompt", revision: q.revision, preview: preview, editable: q.editable, editing: q.editing,
                 paused: q.paused?.name, error: q.error.map(HelperChat.refusal))
  }

  nonisolated static func interaction(_ i: Api.ChatInteraction) -> HelperChat.Interaction {
    .init(id: i.id, key: i.key, approval: i.approval, blocking: i.blocking,
          questions: i.questions.map { q in
            .init(id: q.id, header: q.header, text: q.text, secret: q.secret, options: q.options.map(choice), multiple: q.multiple,
                  custom: q.custom, blocks: blocks(q.content))
          }, turn: i.turn, record: i.record)
  }
}
