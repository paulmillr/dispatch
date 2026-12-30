#if canImport(AppKit)
  import DispatchCore
  import AppKit
  import DispatchLink
  import DispatchWire
  import Observation
  import os

  /// One helper's spaces (the local one's, or a host's: the route ssh.open gave): each backend's tree as the helper sends it
  /// (mux.tree, whole state), shown as spaces, windows and tabs. What the user does goes out as mux commands and shows at
  /// once; the next tree confirms it or takes it back (spec: state from the helper, a fast path in the app).
  @MainActor @Observable
  final class HelperWorkspace {
    /// A backend as it outlives a helper process: its multiplexer (mux_kind) and its server key (mux_tree.key; a backend
    /// without one, by its id on this helper).
    struct Route: Codable, Hashable, Sendable {
      let mux: UInt64
      let key: String
    }
    struct Detached: Codable, Equatable {
      let route: Route
      var presentation: [Space]
      var nodes: [String: UUID]
    }
    private(set) var detachedRoutes: [Detached] = []
    var recovery: SSHReconnectController.Recipe?
    @ObservationIgnored private var dismissals: [UInt64: (route: Route?, task: Task<Void, Never>)] = [:]
    /// Windows the helper reports detached: hidden from their space and listed until restored or forgotten.
    struct DetachedWindow: Equatable {
      let id: UUID
      let node: UInt64
      /// Where it goes back: its own session, else a new space.
      let parent: UInt64?
      let name: String
      let route: Route
      let host: HostID
    }
    private(set) var detachedWindows: [DetachedWindow] = []
    private var forgottenWindows: Set<UUID> = []
    private var missingWindows: [UUID: HelperFailure] = [:]
    private var restoringWindows: Set<UUID> = []
    private var restoreRequests: [UUID: (route: Route, node: UInt64, task: Task<Void, Never>)] = [:]
    /// restoreRequests' routes, read where trees are queued (off the main actor).
    @ObservationIgnored private let restoringRoutes = OSAllocatedUnfairLock(initialState: Set<Route>())
    /// Each route's latest window restore: the next one finishes after it, so windows restored together are presented in
    /// the order they were asked for.
    @ObservationIgnored private var restoreTails: [Route: Task<Void, Never>] = [:]
    private var restoreSpaces: [Route: UUID] = [:]
    @ObservationIgnored private var restoration = System.uuid()
    private var restoring: [Route: Detached] = [:]
    /// The saved spaces a route's newest tree could not give back; its spaces are not shown until it can (`apply`).
    @ObservationIgnored private var unmatched: [Route: Set<UUID>] = [:]
    /// The helper's backends and multiplexers (mux.backends, kept open).
    private(set) var backends: [Api.MuxBackend] = []
    private(set) var multiplexers: [Api.MuxMultiplexer] = []
    @ObservationIgnored private var claims: [UInt16: (enabled: Bool, close: Bool, revision: UInt64)] = [:]
    @ObservationIgnored private var claimRevision: UInt64 = 0
    @ObservationIgnored private var startupFailure: UInt64 = 0
    private(set) var error: String?
    /// Reconnect owns the notice for a lost link, not for something the helper refused.
    @ObservationIgnored private var errorIsDisconnect = false
    /// Whether `error` is the one shown on from the workspace this one replaced on the same route (raised before this
    /// rebind), not one this workspace raised itself.
    @ObservationIgnored private var inherited = false
    /// This workspace's own error: what a reconnect waiting on it fails on. An error from before the rebind stays shown
    /// until dismissed, but it is not this reconnect's.
    var failure: String? { inherited || errorIsNotice ? nil : error }
    /// Whether `error` only tells something (`tell`): shown the same, but nothing failed.
    @ObservationIgnored private var errorIsNotice = false
    @ObservationIgnored private(set) var operations = 0
    @ObservationIgnored private var moves = 0
    @ObservationIgnored private var creations: [Route: [UUID: Task<Void, Never>]] = [:]
    let endpoint: Endpoint
    /// The route this workspace's commands go on (0: the local helper).
    let route: UInt64
    let epoch = AppHelper.objects.epoch
    /// Multiplexer names the user let this helper open as spaces (an SSH link's consent); nil on this Mac.
    private(set) var granted: Set<String>?
    /// The machine its backends run on, for the spaces they open.
    let host: HostID
    /// The runtime's stop under way when this workspace began (the next app's): its calls wait for it, since until then
    /// the helper's link is the stopping one and what they opened there would end with it.
    @ObservationIgnored private let shutdown: Task<Void, Never>?
    @ObservationIgnored private let catalog: Task<AppReplay.Received<Api.MuxBackends>, any Error>
    @ObservationIgnored private var tasks: [UInt64: (retaining: Bool, cancel: () -> Void, wait: () async -> Void)] = [:]
    @ObservationIgnored private var nextTask: UInt64 = 0
    @ObservationIgnored private var stopping: Task<Void, Never>?
    @ObservationIgnored private var listing: AppHelper.Objects.Key?
    @ObservationIgnored private weak var workspace: Workspace?
    /// Each backend's route, by its id on this helper.
    @ObservationIgnored private var routes: [UInt64: Route] = [:]
    @ObservationIgnored private var observations: [Route: AppHelper.Objects.Key] = [:]
    @ObservationIgnored private var identity: [Key: UUID] = [:]
    @ObservationIgnored private var dividers: [UUID: (window: UInt16, divider: UInt32)] = [:]
    @ObservationIgnored private var opening: [Route: Task<UInt64, any Error>] = [:]
    @ObservationIgnored private var pending: [UUID: Task<UInt64, any Error>] = [:]
    /// The newest tab creation: the next one waits for it.
    @ObservationIgnored private var preparing: Task<UInt64, any Error>?
    /// Tabs the layout has shown (`present`): each starts its terminal then, once.
    @ObservationIgnored private var presented: Set<UUID> = []
    @ObservationIgnored private var assigned: [UInt64: UUID] = [:]
    /// Each route's newest tree and its index.
    @ObservationIgnored private(set) var trees: [Route: Tree] = [:]
    /// Backends whose client a pane started (mux_pane.client): opened as spaces, the first one shown selects it.
    @ObservationIgnored private var activating: Set<Route> = []
    /// Routes whose first tree waits while another connection that shows the same sessions is asked whether it lives
    /// (`yields`), and the sessions (by server key) left to that connection, once settled: no space here.
    @ObservationIgnored private var yielding: Set<Route> = []
    @ObservationIgnored private var yielded: [Route: Set<String>] = [:]
    /// Each pane running a backend's client, as the trees told it.
    @ObservationIgnored private var clients: [UInt64: UInt64] = [:]
    /// Hidden tabs still own their physical carrier. Only its source epoch and backend may retire it.
    struct Carriers {
      struct Key: Hashable { let epoch: UInt64; let backend: UInt64; let pane: UInt64 }
      private(set) var epoch: UInt64?
      private(set) var values: [Key: TerminalTab] = [:]
      mutating func update(epoch: UInt64, backend: UInt64, panes: [(id: UInt64, hidden: Bool)], tabs: [UInt64: TerminalTab], only: UInt64? = nil) -> [UUID] {
        guard self.epoch == nil || self.epoch == epoch else { return [] }
        self.epoch = epoch
        let physical = Dictionary(panes.map { ($0.id, $0.hidden) }, uniquingKeysWith: { first, _ in first })
        let ended = values.filter { $0.key.backend == backend && (only == nil || $0.key.pane == only) && physical[$0.key.pane] == nil }.map { $0.value.id }
        values = values.filter { $0.key.backend != backend || (only != nil && $0.key.pane != only) || physical[$0.key.pane] == true }
        for pane in panes where pane.hidden {
          let key = Key(epoch: epoch, backend: backend, pane: pane.id)
          if let tab = tabs[pane.id] { values[key] = tab }
        }
        return ended
      }
      /// Stops carrying `tab`: what it named, to be closed.
      mutating func release(_ tab: UUID) -> [UUID] {
        let ended = values.filter { $0.value.id == tab }
        for key in ended.keys { values.removeValue(forKey: key) }
        return ended.values.map(\.id)
      }
      func retains(_ tab: UUID, epoch: UInt64) -> Bool {
        self.epoch == epoch && values.values.contains { $0.id == tab }
      }
      mutating func end() -> [UUID] {
        let ended = values.values.map(\.id)
        values.removeAll()
        return ended
      }
    }
    @ObservationIgnored private var carriers = Carriers()
    /// What its stop ended: a workspace made from it on the same epoch and route takes them over (init's `previous`).
    @ObservationIgnored private var handed = Carriers()

    /// Client backends a tree named before the catalog listed them, with their pane: opened as the catalog lists them.
    @ObservationIgnored private var uncatalogued: [UInt64: UInt64] = [:]
    /// The panes whose SSH (mux_pane.ssh) the last tree told: told once more as it ends.
    @ObservationIgnored private var carrying: [UInt64: [UInt64: Api.MuxSsh]] = [:]
    /// The host of the tab whose pane started each client's backend: its spaces are on the same host.
    @ObservationIgnored private var origins: [UInt64: TerminalHostContext] = [:]
    @ObservationIgnored private var hosts: [Route: HostID] = [:]
    /// Backends whose client ended while their spaces stay shown (ops fail until it runs again): offline.
    private(set) var lost: Set<UInt64> = []
    @ObservationIgnored private var creating: [Route: Int] = [:]
    /// Names shown before the server confirms them.
    @ObservationIgnored private var renaming: [UUID: (name: String, node: UInt64?, failed: Bool)] = [:]
    /// Spaces and windows hidden while the server closes them; a failed close shows them again.
    @ObservationIgnored private var closing: Set<UInt64> = []
    /// A chat leaves the layout immediately, but keeps its terminal and discovery until its quit finishes.
    @ObservationIgnored private var preparingCloses: [UInt64: Space] = [:]
    /// Closing nodes no tree has shown yet (a dismissed creation's terminal): kept closing until one does.
    @ObservationIgnored private var unseen: Set<UInt64> = []
    /// Created terminals of dismissed windows: their window is detached once a tree shows it.
    @ObservationIgnored private var detaching: Set<UInt64> = []
    /// Focus commands in flight per route: their trees don't move the app's selection.
    @ObservationIgnored private var focusing: [Route: Int] = [:]
    @ObservationIgnored private var focused: [Route: Int] = [:]
    @ObservationIgnored private var focusTargets: [UInt64: Int] = [:]
    /// A multiplexer's own commands in flight per route (mux.command): the server's pane focus is taken while they run and
    /// from the tree after their answer (a prefix binding moves it), instead of the app's own staying (upstream
    /// HelperWorkspace `commanding`).
    @ObservationIgnored private var commanding: [Route: Int] = [:]
    /// A tmux session's own prefix table and its reads.
    private struct PrefixRead {
      /// nil: not answered yet; `.some(nil)`: no prefix Dispatch can see.
      var table: PrefixTable?? = nil
      var reading: Int?
      var again = false
      var failures = 0
    }
    /// Read when a session shows, after each prefix sequence, and after reopen. Failed initial reads retry
    /// with the next trees, up to three tries. A session leaving the tree leaves this cache too.
    @ObservationIgnored private var prefixReads: [Route: [UInt64: PrefixRead]] = [:]
    @ObservationIgnored private var prefixRead = 0
    /// The focus each route's last tree reported: a change is another client's selection.
    @ObservationIgnored private var lastFocus: [Route: UInt64] = [:]
    /// The server focuses the trees applied while this app's focus requests ran (`focus` to `settled`).
    @ObservationIgnored private var focusSeen: [Route: Set<UInt64>] = [:]
    /// Spaces shown while their creation is pending: created terminal -> the space it fills.
    @ObservationIgnored private var adoptedSpaces: [UInt64: UUID] = [:]
    /// Windows dismissed while their creation was in flight: what the server creates for them is detached.
    @ObservationIgnored private var dismissed: Set<UUID> = []
    /// Spaces shown before the server has them (a creation or a move in flight): trees keep them until adopted.
    @ObservationIgnored private var pendingSpaces: Set<UUID> = []
    @ObservationIgnored private var confirming: Set<UUID> = []
    @ObservationIgnored private var placing: [UUID: Task<Void, Never>] = [:]
    /// Spaces a host move (not the user's) is still making for its window -> the space node the window leaves.
    @ObservationIgnored private var hostMoves: [UUID: UInt64] = [:]
    /// A move this app shows is still unanswered, or its refusal not yet undone.
    var moving: Bool { moves > 0 || !placing.isEmpty }
    @ObservationIgnored private var relocating: [UInt64: Task<Void, Never>] = [:]
    /// Terminals of a window moving to a new space -> the space node they leave.
    @ObservationIgnored private var movedFrom: [UInt64: UInt64] = [:]
    /// Moving terminals the selection follows: terminal -> the space it leaves.
    @ObservationIgnored private var following: [UInt64: UUID] = [:]
    @ObservationIgnored private var selections: [UInt64: (space: UUID, split: Workspace.NativeSplitPlacement?)] = [:]
    @ObservationIgnored private(set) var stopped = false
    @ObservationIgnored private var available: [UInt64: (cols: UInt16, rows: UInt16)] = [:]
    /// Windows shown while their creation is pending (no helper node yet).
    @ObservationIgnored private var placeholders: Set<UUID> = []
    /// Terminals some tree has shown; only these can be gone from a later one.
    @ObservationIgnored private var seen: Set<UInt64> = []
    @ObservationIgnored private var subscribing: [Route: (id: UUID, task: Task<Void, Never>)] = [:]
    /// Created terminal -> the placeholder window it fills: the window keeps the id it showed while connecting.
    @ObservationIgnored private var adopted: [UInt64: UUID] = [:]

    private struct Key: Hashable {
      enum Entity: Hashable {
        case node(String)
        case divider(UInt16, UInt32, Int)
      }
      let route: Route
      let entity: Entity
    }

    enum Endpoint: Hashable, Sendable {
      case local
      case remote(SSHConnectionID)
      var connection: SSHConnectionID? {
        if case .remote(let id) = self { id } else { nil }
      }
    }

    /// How a close treats running work: ask when a program runs (mux.dismiss), keep it running detached, or end it.
    enum Policy: Sendable { case prompt, detach, terminate }

    /// Where a moved node goes: a new space of its own, its own window in its session, or back where it was shown.
    enum Place: Sendable {
      case workspace(String)
      case extract(String)
      case restore
    }

    typealias Tree = Mux.Tree

    var retained: [Detached] {
      var entries = Set(owned.compactMap { $0.backend.flatMap { routes[$0] } }).map { route in
        Detached(route: lasting(route), presentation: owned.filter { $0.backend.flatMap { routes[$0] } == route },
          nodes: Dictionary(uniqueKeysWithValues: identity.compactMap { key, id in // unique-keys: the entries of a dictionary (identity)
            guard key.route == route, case .node(let node) = key.entity else { return nil }
            return (node, id)
          }))
      }
      for var entry in restoring.values {
        let known = Set(entries.flatMap(\.presentation).map(\.id))
        entry.presentation = entry.presentation.compactMap { saved in
          guard !known.contains(saved.id) else { return nil }
          return workspace?.spaces.first { $0.id == saved.id }
        }
        guard !entry.presentation.isEmpty else { continue }
        if let index = entries.firstIndex(where: { $0.route == entry.route }) {
          entries[index].presentation += entry.presentation
          entries[index].nodes.merge(entry.nodes) { current, _ in current }
        } else { entries.append(entry) }
      }
      return entries
    }

    init(workspace: Workspace?, endpoint: Endpoint = .local, granted: Set<String>? = nil, host: HostID = .local,
         previous: HelperWorkspace? = nil, retained saved: [Detached] = []) {
      self.workspace = workspace
      self.endpoint = endpoint
      let route = endpoint == .local ? 0 : endpoint.connection.flatMap { id in AppHelper.routes.withLock { $0[id] } } ?? 0
      self.route = route
      self.granted = granted
      self.host = host
      // Explicit restoration survives reassociation of the old workspace to the new connection.
      let retained = saved.isEmpty ? previous?.retained ?? [] : saved
      if let previous {
        if previous.epoch == epoch, previous.route == route {
          startupFailure = previous.startupFailure
          error = previous.error
          errorIsDisconnect = previous.errorIsDisconnect
          errorIsNotice = previous.errorIsNotice
          inherited = true
          // The same route still carries its hidden logins: this workspace keeps them (a grant widened on that route).
          carriers = previous.handed
        }
        identity = previous.identity
        if saved.isEmpty { detachedRoutes = previous.detachedRoutes }
        pendingSpaces = previous.pendingSpaces
        renaming = previous.renaming.mapValues { (name: $0.name, node: nil, failed: false) }
      }
      let shutdown = TerminalRuntime.shared.shutdown
      self.shutdown = shutdown
      catalog = Task {
        await shutdown?.value
        try Task.checkCancellation()
        return try await Mux.capture(route: route)
      }
      own(catalog)
      let cataloguing = Task {
        do {
          let listed = try await catalog.value
          guard !stopped else { return }
          let batch = AppReplay.Batch(inputs: listed.application.map { [$0] } ?? [], coalesced: [])
          let update: @MainActor @Sendable () -> Void = { [weak self] in
            MainActor.assumeIsolated {
              guard let self, !self.stopped else { return }
              self.catalogued(listed.value)
              for var entry in retained where self.permitted(entry.route.mux) {
                if saved.isEmpty, previous != nil {
                  entry.presentation.removeAll { space in self.workspace?.spaces.contains(where: { $0.id == space.id }) != true }
                }
                if !entry.presentation.isEmpty { self.reopen(entry) }
              }
              self.claim(TerminalRuntime.shared.preferences.spaces)
            }
          }
          if AppReplay.controlled {
            let applied = await withCheckedContinuation { completed in
              AppReplay.apply(batch, enqueue: { DispatchQueue.main.async(execute: $0) },
                completed: { completed.resume(returning: $0) }) { MainActor.assumeIsolated { update() } }
            }
            guard applied else { throw CancellationError() }
          } else { AppReplay.observe(batch) { update() } }
          // Later catalogs (a server started or gone) replace this one.
          try Task.checkCancellation()
          let object = try await Mux.backends(route: route) { [weak self] heard in
            let input = AppReplay.Received(heard, consumer: "workspace.catalog")
            DispatchQueue.main.async {
              MainActor.assumeIsolated {
                guard let self, !self.stopped else { return }
                let batch = AppReplay.Batch(inputs: input.application.map { [$0] } ?? [], coalesced: [])
                AppReplay.apply(batch, enqueue: { DispatchQueue.main.async(execute: $0) }) { [weak self] in
                  MainActor.assumeIsolated {
                    guard let self, !self.stopped else { return }
                    switch input.value {
                    case .state(let state): self.catalogued(state)
                    case .lost: self.ended(LinkError.lost)
                    case .gone: break
                    }
                  }
                }
              }
            }
          }
          if stopped { Mux.close(object, route: route) } else { listing = object }
        } catch { fail(error) }
      }
      own(cataloguing)
    }

    /// The multiplexers whose sessions Dispatch shows. The protocol names more than the app supports: any other is left
    /// out of the catalog, so it is never claimed, opened or restored.
    nonisolated static let supported: Set<Api.MuxKind> = [.native, .tmux]

    private func catalogued(_ listed: Api.MuxBackends) {
      if !stopped, epoch == AppHelper.objects.epoch, let failure = listed.failure, failure.position > startupFailure {
        startupFailure = failure.position
        fail(ShownFailure(failure.message))
      }
      multiplexers = listed.multiplexers.filter { Self.supported.contains($0.kind) }
      let known = listed.backends.filter { Self.supported.contains($0.kind) }
      backends = known.filter { permitted(UInt64($0.kind.rawValue)) }
      for backend in known where routes[UInt64(backend.id)] == nil {
        routes[UInt64(backend.id)] = Self.route(backend)
      }
      for (backend, terminal) in uncatalogued {
        guard let route = routes[backend] else { continue }
        uncatalogued[backend] = nil
        if clients[terminal] == backend { activate(backend, route: route, terminal: terminal) }
      }
      claim(TerminalRuntime.shared.preferences.spaces)
    }

    /// A backend's route as the catalog names it: its kind, its server key (else its id here).
    static func route(_ backend: Api.MuxBackend) -> Route {
      Route(mux: UInt64(backend.kind.rawValue), key: backend.target ?? String(backend.id))
    }

    /// The name of the multiplexer behind a backend id; nil before that backend opened.
    func multiplexer(of backend: UInt64) -> String? { kind(of: backend)?.name }

    /// What names a space's session for as long as its server runs, whatever ids a launch gives it: the server's key and
    /// the session's in it (tmux $1). Nil for a plain space, and while the server has told no key.
    func sessionKey(_ space: Space) -> String? {
      guard let backend = space.backend, let node = space.node, let route = routes[backend] else { return nil }
      return trees[route]?.tree.sessions.first { UInt64($0.id) == node }.flatMap { sessionKey($0, backend: backend, route: route) }
    }

    private func sessionKey(_ session: Api.MuxSession, backend: UInt64, route: Route) -> String? {
      // A route opened before the server's key was known names the backend by its id, which only this helper knows.
      let server = UInt16(route.key) == nil ? route.key : backends.first { UInt64($0.id) == backend }?.target
      guard let server, let target = session.target else { return nil }
      return "\(route.mux) \(server) \(target)"
    }

    func source(_ route: Route) -> String {
      backends.first { Self.route($0) == route && $0.name != route.key }?.name
        ?? multiplexers.first { UInt64($0.kind.rawValue) == route.mux }?.kind.name ?? "Terminal"
    }

    /// Whether a backend's sessions live outside the app (a tmux server's), so the app can let go of them.
    func external(_ backend: UInt64) -> Bool { kind(of: backend)?.external == true }

    func kind(of backend: UInt64) -> Api.MuxMultiplexer? {
      routes[backend].flatMap { route in multiplexers.first { UInt64($0.kind.rawValue) == route.mux } }
    }

    /// Whether each external multiplexer's clients started in terminals open as spaces (by name).
    func claim(_ spaces: [String: Bool]) {
      claims = claims.filter { id, _ in multiplexers.contains { $0.kind.rawValue == id && $0.external } && permitted(UInt64(id)) }
      for kind in multiplexers where kind.external {
        let name = kind.kind.name ?? "", mux = UInt64(kind.kind.rawValue)
        if stopped {
          if !spaces[on: name] || !permitted(mux) {
            for space in owned where space.backend.flatMap({ routes[$0]?.mux }) == mux {
              if let node = space.node { close(node, policy: .terminate) }
            }
          }
          continue
        }
        guard permitted(mux) else { continue }
        let close = workspace?.closeLaunching[on: name] ?? false
        let enabled = spaces[on: name], id = kind.kind.rawValue
        if let previous = claims[id], previous.enabled == enabled && previous.close == close { continue }
        claimRevision += 1
        let revision = claimRevision
        claims[id] = (enabled, close, revision)
        perform { route in
          guard !self.stopped, self.claims[id]?.revision == revision else { return }
          do {
            try await Mux.send(Api.Commands.MuxClaim.self, .init(kind: kind.kind, enabled: enabled, closeLaunching: close), route: route, epoch: self.epoch)
          } catch {
            if self.claims[id]?.revision == revision { self.claims.removeValue(forKey: id) }
            throw error
          }
        }
      }
    }

    var disposable: Bool {
      stopped && owned.isEmpty && detachedRoutes.isEmpty && detachedWindows.isEmpty
    }

    /// The spaces this helper's backends show: ids are only unique within one helper.
    private var owned: [Space] {
      workspace?.spaces.filter { $0.remote == endpoint.connection } ?? []
    }

    func closingSpace(containing tab: UUID) -> Space? {
      preparingCloses.first { node, space in
        space.tabs.contains { $0.id == tab && $0.terminal == node }
          || space.containers.contains { $0.node == node && $0.terminals.contains { $0.id == tab } }
      }?.value
    }

    /// The tab showing a terminal of this helper.
    func tab(of terminal: UInt64) -> UUID? {
      let tabs = owned.flatMap(\.tabs)
      let shown = tabs.first { $0.terminal == terminal }?.id
      // A retained tab may still show the same number. Prefer the renderer attached on this route.
      if let tab = assigned[terminal], let pane = TerminalRuntime.shared.views[tab]?.surface as? PaneBackend,
        pane.route == route, pane.pane.map(UInt64.init) == terminal, pane.state != nil,
        tabs.first(where: { $0.id == tab })?.terminal == terminal { return tab }
      return shown ?? preparingCloses[terminal]?.tabs.first { $0.terminal == terminal }?.id
        ?? assigned[terminal] ?? carriers.values.first { $0.key.pane == terminal }?.value.id
    }

    func terminal(of tab: UUID) -> UInt64? {
      Self.target(tab, in: owned) ?? assigned.first { $0.value == tab }?.key
    }

    /// This app reads `tab`'s screen from its own renderer while it is off screen (`TerminalView.agentMenuScreen`: Chat
    /// adopting what was typed in Claude's prompt, tests): the helper sends its newest state and follows it a while
    /// (mux.read), so the next read is current.
    func screenRead(_ tab: UUID) { surface(of: tab)?.screenRead() }

    /// The helper sends `tab`'s states at the hidden rate (`PaneBackend.paced`): its renderer may still show an older screen.
    func holding(_ tab: UUID) -> Bool { surface(of: tab)?.paced == true }

    private func surface(of tab: UUID) -> PaneBackend? {
      terminal(of: tab) == nil ? nil : TerminalRuntime.shared.views[tab]?.surface as? PaneBackend
    }

    /// The pane a tree shows, as the helper sent it (its program, its SSH, its agent).
    func pane(_ id: UInt64) -> Api.MuxPane? { trees.values.lazy.compactMap { $0.panes[id] }.first }

    private func permitted(_ mux: UInt64) -> Bool {
      guard let granted else { return true }
      return multiplexers.first { UInt64($0.kind.rawValue) == mux }.map { !$0.external || granted.contains($0.kind.name ?? "") } ?? false
    }

    private func owns(_ terminal: UInt64) -> Bool {
      !stopped && epoch == AppHelper.objects.epoch && workspace?.helpers[endpoint] === self
        && watching?.terminal == terminal && TerminalRuntime.shared.preferences.spaces[on: "tmux"]
    }

    private func admitted(_ route: Route, finishing tree: Api.MuxTree? = nil) -> Bool {
      if permitted(route.mux) { return true }
      guard route.mux == UInt64(Api.MuxKind.tmux.rawValue), !stopped,
        epoch == AppHelper.objects.epoch, workspace?.helpers[endpoint] === self else { return false }
      if let terminal = watching?.terminal, owns(terminal), let backend = clients[terminal], routes[backend] == route { return true }
      return observations[route] != nil && trees[route] != nil
        && tree.map { $0.sessions.isEmpty && $0.detached.isEmpty && $0.active == nil && $0.focus == nil } == true
    }

    /// Retire only withdrawn backend routes; their terminal views stay available for recovery.
    func reduce(to features: Set<String>) -> Set<UUID> {
      granted = granted.map { $0.intersection(features) } ?? features
      let withdrawn = Set(routes.values.filter { !permitted($0.mux) })
      let spaces = owned.filter { space in space.backend.flatMap { routes[$0] }.map(withdrawn.contains) == true }
      let tabs = Set(spaces.flatMap(\.tabs).map(\.id))
      for route in withdrawn {
        opening.removeValue(forKey: route)?.cancel()
        subscribing.removeValue(forKey: route)?.task.cancel()
        observations.removeValue(forKey: route).map { Mux.close($0, route: self.route) }
        activating.remove(route)
      }
      for (backend, route) in routes where withdrawn.contains(route) { lost.insert(backend) }
      for tab in tabs {
        if let terminal = spaces.flatMap(\.tabs).first(where: { $0.id == tab })?.terminal {
          TerminalRuntime.shared.chat.helperExited(endpoint, terminal: terminal,
            status: "The terminal's integration is disabled. This transcript is read-only.", disabled: true)
        }
        pending.removeValue(forKey: tab)?.cancel()
      }
      backends.removeAll { !permitted(UInt64($0.kind.rawValue)) }
      return tabs.union(spaces.flatMap(\.containers).map(\.id))
    }

    func bind(_ workspace: Workspace?) {
      self.workspace = workspace
    }

    /// Returns once the terminals being created for tabs (`prepare`) are bound to their tabs.
    func created() async { for task in Array(pending.values) { _ = try? await task.value } }

    /// A tab the layout shows starts its terminal now, not when a render mounts its view. Only once a window shows the
    /// workspace: one no window shows mounts nothing, so it starts nothing.
    func present(_ tab: TerminalTab) {
      guard let workspace, workspace.allTabIDs.contains(where: { TerminalRuntime.shared.views[$0]?.window != nil }),
        presented.insert(tab.id).inserted else { return }
      prepare(tab)
    }

    func prepare(_ tab: TerminalTab) {
      // A connecting placeholder has no terminal of its own: the helper's reply brings it.
      guard !stopped, tab.terminal == nil, !tab.isConnecting, !tab.isGone, pending[tab.id] == nil,
        !TerminalRuntime.shared.hosts.reconnect.awaitingRestore(tab.id) else { return }
      // Tabs are created in the order the app prepared them: the helper numbers panes as their creations come, and
      // which of two waits (the catalog, the route's root) ends first must not decide which tab gets which.
      let previous = preparing
      let task = Task<UInt64, any Error> {
        _ = await previous?.result
        defer { pending.removeValue(forKey: tab.id) }
        do {
          let listed = try await catalog.value.value
          guard let backend = listed.backends.first(where: \.default) else {
            throw HelperFailure(code: "unavailable", message: "Default backend is unavailable.")
          }
          let route = Self.route(backend)
          let parent = try await root(route)
          try Task.checkCancellation()
          creating[route, default: 0] += 1
          defer {
            creating[route, default: 0] -= 1
            if creating[route] == 0, let tree = trees[route] {
              do { try apply(tree, route: route) } catch { fail(error) }
            }
          }
          let local = endpoint == .local
          // The tab as it is now: its command or directory can have changed since it was shown.
          let latest = owned.flatMap(\.tabs).first { $0.id == tab.id } ?? tab
          // Settings › General › Tabs & spaces › Shell: a plain local tab runs it instead of the login shell.
          let shell = local && latest.machine == .local && latest.launchCommand == nil ? TerminalRuntime.shared.shellCommand : nil
          let directory = local ? (latest.machine == .local ? latest.directory : System.home.path) : nil
          let command = latest.launchCommand ?? (local ? latest.machine.command() : nil) ?? shell
          let created = try await Mux.send(Api.Commands.MuxCreate.self, .init(
            parent: try Mux.node(parent), directory: directory.map { Array($0.utf8) }, command: command), route: self.route, epoch: self.epoch)
          let terminal = UInt64(created.pane)
          guard !stopped, owned.flatMap(\.tabs).contains(where: { $0.id == tab.id }) else {
            try await Task { try await Mux.send(Api.Commands.MuxKill.self, .init(node: created.pane), route: self.route, epoch: self.epoch) }.value
            throw CancellationError()
          }
          assigned[terminal] = tab.id
          workspace?.updateLayout { next in
            if let (s, p, t) = next.location(ofTab: tab.id) {
              next.spaces[s].panes[p].tabs[t].terminal = terminal
            }
          }
          if let workspace { Self.show(tab.id, in: workspace) }
          // Settings › General › Tabs & spaces › Startup command: typed into a plain local shell, which reads it at its
          // first prompt (upstream HelperWorkspace typed it through the helper once the terminal was made).
          let startup = TerminalRuntime.shared.preferences.startupCommand.trimmingCharacters(in: .whitespaces)
          if local, latest.machine == .local, latest.launchCommand == nil, !startup.isEmpty, !FilesTerminalCommand.hasControlCharacters(startup) {
            (TerminalRuntime.shared.views[tab.id]?.surface as? PaneBackend)?.type(Array((startup + "\r").utf8))
          }
          return terminal
        } catch {
          if !stopped { fail(error) }
          throw error
        }
      }
      own(task)
      preparing = task
      pending[tab.id] = task
    }

    /// The backend's first session: what a tab created outside any space goes into.
    private func root(_ route: Route) async throws -> UInt64 {
      if let session = trees[route]?.tree.sessions.first { return UInt64(session.id) }
      if let task = opening[route] { return try await task.value }
      let task = Task<UInt64, any Error> {
        try await withCheckedThrowingContinuation { waiting in
          guard !stopped, !Task.isCancelled else { waiting.resume(throwing: CancellationError()); return }
          roots[route, default: []].append(waiting)
          open(route)
        }
      }
      own(task)
      opening[route] = task
      return try await task.value
    }

    /// What waits for a backend's first session (`root`): answered by the first tree that has one, failed with its
    /// subscription or the workspace's stop.
    @ObservationIgnored private var roots: [Route: [CheckedContinuation<UInt64, any Error>]] = [:]

    private func rooted(_ route: Route, _ result: Result<UInt64, any Error>) {
      for waiting in roots.removeValue(forKey: route) ?? [] { waiting.resume(with: result) }
      if case .failure = result { opening.removeValue(forKey: route) }
    }

    private func id(_ key: Key) -> UUID {
      if let id = identity[key] { return id }
      // Its fields, not "\(key)": a private type's description names its address.
      let id = System.uuid(for: "\(key.route.mux) \(key.route.key) \(key.entity)")
      identity[key] = id
      return id
    }

    func open(_ backend: Api.MuxBackend) {
      open(Self.route(backend))
    }

    private func open(_ route: Route) {
      guard !stopped, observations[route] == nil, subscribing[route] == nil else { return }
      prefixReads[route] = nil
      let generation = System.uuid()
      operations += 1
      let task = Task {
        defer { operations -= 1 }
        do {
          await shutdown?.value
          try Task.checkCancellation()
          guard !stopped, subscribing[route]?.id == generation else { return }
          // A server key kept from an earlier helper process names its backend by the id this helper gives it. A backend
          // this helper already lists, such as a typed `tmux -CC` attach's own, opens by its id: mux.find attaches every
          // session of the server, which is a restore's job, while a typed attach shows only its own session (0.1.6).
          let backend: UInt16
          if let id = UInt16(route.key) { backend = id } else if let live = backends.first(where: { Self.route($0) == route }) {
            backend = live.id
          } else if Self.savedByOlderHelper(route) {
            // A tmux server 0.1.11 saved by its own helper's key, which this helper cannot read. Its sessions still
            // run: the space attaches to the host's own tmux server as it is now (what the saved layout named that is
            // not there any more stays, read-only), or says how to open it when none runs. Asked for by the empty key:
            // the tmux the catalog lists before any server opened is only where new spaces are made.
            do {
              backend = try await Mux.send(Api.Commands.MuxFind.self, .init(kind: .tmux, key: ""), route: self.route, epoch: self.epoch).id
            } catch is HelperFailure {
              throw HelperFailure(code: "restore", message: "This space was saved by an earlier version of Dispatch, and its tmux server is not found again. Its sessions still run: open them with New Space.")
            }
            tell("This space was saved by an earlier version of Dispatch: it shows the host's tmux sessions as they are now.")
          } else {
            backend = try await Mux.send(Api.Commands.MuxFind.self, .init(kind: Api.MuxKind(rawValue: UInt16(route.mux)), key: route.key), route: self.route, epoch: self.epoch).id
          }
          try Task.checkCancellation()
          guard !stopped, subscribing[route]?.id == generation else { return }
          routes[UInt64(backend)] = route
          // Reopening registers a new backend generation. Restore against the old one first.
          if let entry = restoring[route], let tree = trees[route] {
            let requested = Set(entry.presentation.map(\.id))
            let nodes = tree.order.filter { $0.detached && entry.nodes[$0.key].map(requested.contains) == true }
            guard Set(nodes.compactMap { entry.nodes[$0.key] }).count == nodes.count else {
              throw HelperFailure(code: "invalid_response", message: "A detached space has more than one current node.")
            }
            for node in nodes {
              try await Mux.send(Api.Commands.MuxDetach.self, .init(node: try Mux.node(node.id), detached: false), route: self.route, epoch: self.epoch)
              try Task.checkCancellation()
              guard !stopped, subscribing[route]?.id == generation else { return }
            }
          }
          // Trees are whole states: of consecutive ones still queued for the main actor only the newest applies. Not
          // while a window restore on this route is pending: its space selects the focus of the first tree that shows it.
          let (ready, more) = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))
          defer { more.finish() }
          let queue = OSAllocatedUnfairLock(initialState: [AppReplay.Received<Mux.Heard<Api.MuxTree>>]())
          let restoring = restoringRoutes
          let object = try await Mux.tree(backend, route: self.route) { [weak self] heard in
            let input = AppReplay.Received(heard, consumer: "workspace.mux.tree")
            let ordered = restoring.withLock { $0.contains(route) }
            let first = queue.withLock { queue in
              if !ordered, case .state = heard, case .state? = queue.last?.value {
                let previous = queue[queue.count - 1]
                var replacement = input
                replacement.coalesced = previous.coalesced + (previous.application.map { [$0] } ?? [])
                queue[queue.count - 1] = replacement
                return false
              }
              queue.append(input)
              return queue.count == 1
            }
            guard first else { return }
            DispatchQueue.main.async {
              MainActor.assumeIsolated {
                guard let self, self.subscribing[route]?.id == generation else { more.finish(); return }
                // Native drains once, just where the original dispatcher did. Replay leaves the live queue intact
                // until the permitted batch's last input callback has finished admitting all its members.
                let controlled = AppReplay.controlled
                let values = queue.withLock { queue in
                  defer { if !controlled { queue = [] } }
                  return queue
                }
                let batch = AppReplay.Batch(inputs: values.compactMap(\.application), coalesced: values.flatMap(\.coalesced))
                AppReplay.apply(batch, enqueue: { DispatchQueue.main.async(execute: $0) }, prepare: { [weak self] in
                  // Preparation takes the live queue BEFORE Started releases later source inputs. The returned
                  // callback still applies this whole batch synchronously on the original MainActor turn.
                  let values = controlled ? queue.withLock({ queue in defer { queue = [] }; return queue }) : values
                  return { [weak self] in
                    MainActor.assumeIsolated {
                      for input in values {
                        guard let self, self.subscribing[route]?.id == generation else { more.finish(); return }
                        let heard = input.value
                        self.heard(heard, backend: backend, route: route)
                        if case .state(let value) = heard { more.yield(self.admitted(route, finishing: value) && self.trees[route]?.tree == value) }
                        else { more.yield(false) }
                        more.finish()
                      }
                    }
                  }
                })
              }
            }
          }
          if stopped || Task.isCancelled || subscribing[route]?.id != generation {
            Mux.close(object, route: self.route)
          } else { observations[route] = object }
          for await owned in ready { guard owned else { throw LinkError.lost }; break }
          try Task.checkCancellation()
        } catch {
          guard !stopped, !Task.isCancelled, subscribing[route]?.id == generation else { return }
          failed(route, error)
        }
      }
      own(task)
      subscribing[route] = (generation, task)
    }

    /// A route's subscription failed: a restore it carried that shows nothing yet ends with it.
    private func failed(_ route: Route, _ error: any Error) {
      rooted(route, .failure(error))
      subscribing.removeValue(forKey: route)?.task.cancel()
      observations.removeValue(forKey: route)
      // An offline visible target remains required after a failed reopen.
      let visible = restoring[route]?.presentation.contains { saved in
        workspace?.spaces.contains { $0.id == saved.id } == true
      } == true
      if !visible, restoring.removeValue(forKey: route) != nil { restored(route) }
      fail(error)
    }

    /// The helper ended (its objects end with it): the local workspace comes back on the next helper.
    private func ended(_ error: any Error) {
      guard !stopped else { return }
      if endpoint == .local { return TerminalRuntime.shared.restart(self) }
      fail(error)
    }

    #if DEBUG
    /// Tests (HostileValueTests): `value` as `backend`'s tree on `route`, taken the way a pushed tree is.
    func hear(_ value: Api.MuxTree, backend: UInt16, route: Route) {
      routes[UInt64(backend)] = route
      heard(.state(value), backend: backend, route: route)
    }
    #endif

    private func heard(_ heard: Mux.Heard<Api.MuxTree>, backend: UInt16, route: Route) {
      guard !stopped, epoch == AppHelper.objects.epoch, routes[UInt64(backend)] == route else { return }
      switch heard {
      case .lost:
        lost.insert(UInt64(backend))
        trees.removeValue(forKey: route)
        rooted(route, .failure(LinkError.lost))
        ended(LinkError.lost)
      // Its backend is lost (a tmux backend whose control client was cut off, or ended with nothing left): offline, its
      // spaces and the tree they showed stay; the helper's next tree of it (a client attached again) brings it back.
      case .gone:
        lost.insert(UInt64(backend))
      case .state(let value):
        guard admitted(route, finishing: value) else { return }
        let tree = Tree(value, backend: backend)
        // A tree no view can take (ids repeated, a layout naming another window's panes) is dropped whole.
        guard tree.valid else { return diagnostic("Mux tree of backend \(backend) on route \(self.route) is not valid; dropped") }
        guard carriers.epoch == nil || carriers.epoch == AppHelper.objects.epoch else { return }
        lost.remove(tree.backend)
        guard trees[route]?.tree != value else { return }
        trees[route] = tree
        if let session = value.sessions.first { rooted(route, .success(UInt64(session.id))) }
        if yields(tree, route: route) { return }
        take(tree, route: route)
      }
    }

    private func take(_ tree: Tree, route: Route) {
      do {
        if creating[route, default: 0] == 0 { try apply(tree, route: route) }
      } catch { fail(error) }
      told(tree)
      inherit(tree.backend)
      if activating.contains(route), let space = owned.first(where: { $0.backend == tree.backend }) {
        activating.remove(route)
        workspace?.selectSpace(space.id)
      }
    }

    /// The space here that shows the session `target` of `route`'s server, while its control client runs.
    private func shown(_ target: String, on route: Route) -> UUID? {
      guard !stopped, epoch == AppHelper.objects.epoch, let tree = trees[route], !lost.contains(tree.backend), restoring[route] == nil,
        let session = tree.tree.sessions.first(where: { $0.target == target && !$0.detached }),
        !closing.contains(UInt64(session.id)) else { return nil }
      return owned.first { $0.backend == tree.backend && $0.node == UInt64(session.id) }?.id
    }

    /// The first tree of a client typed in a pane (`activating`) can name sessions another connection to this host shows
    /// already (ssh and `tmux -CC attach` typed again in another tab): they stay that connection's, one space each. True
    /// while that is being settled: the tree waits.
    private func yields(_ tree: Tree, route: Route) -> Bool {
      if yielding.contains(route) { return true }
      // A key that is only this helper's id names no server another helper could know.
      guard activating.contains(route), yielded[route] == nil, restoring[route] == nil, UInt16(route.key) == nil, let workspace else { return false }
      let targets = tree.tree.sessions.filter { !$0.detached }.compactMap(\.target)
      let others = workspace.helpers.values.filter { other in
        other !== self && other.host == host && targets.contains { other.shown($0, on: route) != nil }
      }
      guard !others.isEmpty else { return false }
      yielding.insert(route)
      operations += 1
      own(Task {
        defer { operations -= 1; yielding.remove(route) }
        // A link that died is noticed only minutes later, and is why one logs in again: only a connection that answers
        // keeps its spaces.
        var living: [HelperWorkspace] = []
        for other in others where await other.answers(route) { living.append(other) }
        guard !stopped, !Task.isCancelled, let tree = trees[route] else { return }
        settle(tree, route: route, with: living)
      })
      return true
    }

    /// Whether this connection's server answers now: one read through its control client.
    private func answers(_ route: Route) async -> Bool {
      guard !stopped, let tree = trees[route], let session = tree.tree.sessions.first(where: { !$0.detached }) else { return false }
      let link = self.route, epoch = self.epoch
      let limit = endpoint.connection.map { SSHLinkTimeout.reply(for: $0) } ?? .seconds(3)
      do {
        _ = try await SSHTimeout.run(limit, "tmux") {
          try await Mux.send(Api.Commands.MuxPrefix.self, .init(node: session.id), route: link, epoch: epoch)
        }
        return true
      } catch { return false }
    }

    /// Leaves the sessions `others` show to them. With nothing else to show here, the space that was there is selected,
    /// the client just typed detaches and its hidden login closes.
    private func settle(_ tree: Tree, route: Route, with others: [HelperWorkspace]) {
      yielding.remove(route)
      let sessions = tree.tree.sessions.filter { !$0.detached }
      var kept: [UInt64: UUID] = [:], targets: Set<String> = []
      for session in sessions {
        guard let target = session.target, let space = others.lazy.compactMap({ $0.shown(target, on: route) }).first else { continue }
        kept[UInt64(session.id)] = space
        targets.insert(target)
      }
      guard let first = sessions.first, kept.count == sessions.count else {
        yielded[route] = targets
        return take(tree, route: route)
      }
      let focused = tree.focus.flatMap { focus in kept.first { tree.under(focus, $0.key) }?.value }
        ?? sessions.lazy.compactMap { kept[UInt64($0.id)] }.first
      activating.remove(route)
      let launchers = sources(tree.backend)
      // Nothing of this backend is shown: its later trees (the ended client's) are not heard. Typed again, it opens anew.
      subscribing.removeValue(forKey: route)?.task.cancel()
      if let object = observations.removeValue(forKey: route) { Mux.close(object, route: self.route) }
      trees.removeValue(forKey: route)
      perform { link in
        defer { for tab in launchers { self.release(carrier: tab) } }
        // As typed at tmux: the client leaves and its terminal is a shell again.
        try await Mux.send(Api.Commands.MuxCommand.self, .init(node: first.id, text: "detach-client"), route: link, epoch: self.epoch)
      }
      if let focused { workspace?.selectSpace(focused) }
    }

    /// What a tree's panes say beyond the layout: each pane's SSH (a typed login's route makes its tab that host's, an
    /// ordinary one that host's, unverified), and a multiplexer client in a pane, whose backend opens as spaces here.
    private func told(_ tree: Tree, only: UInt64? = nil) {
      let panes = tree.panes.values.filter { only == nil || UInt64($0.id) == only }
      let sshes = Dictionary(uniqueKeysWithValues: panes.compactMap { pane in pane.ssh.map { (UInt64(pane.id), $0) } }) // unique-keys: tree.panes is keyed by pane id
      let previous = carrying[tree.backend] ?? [:]
      let ended = Set(previous.keys).subtracting(sshes.keys)
      carrying[tree.backend] = sshes
      // Only this Mac's own helper's panes run an ssh here. A host's tree is the host's word: its pane's ssh (destination,
      // options, executable, route) never becomes a binding, a command, a typed login or a saved recipe on this Mac.
      for pane in panes where route == 0 && (pane.ssh != nil || ended.contains(UInt64(pane.id))) {
        let terminal = UInt64(pane.id), ssh = pane.ssh
        if let ssh, let typed = ssh.route { TerminalRuntime.shared.ssh.typed(typed, pane: (terminal, route, ssh.destination)) }
        else {
          if !stopped, let prior = previous[terminal] {
            TerminalRuntime.shared.ssh.originEnded(terminal, route: route, epoch: epoch, previous: prior, current: ssh)
          }
          TerminalRuntime.shared.hosts.observed(terminal, route: route, ssh: ssh?.destination, process: ssh?.process)
        }
      }
      for pane in panes {
        let terminal = UInt64(pane.id)
        guard let client = pane.client, Self.supported.contains(client.kind) else {
          // A launcher can end after import while its independently observed backend stays available.
          clients.removeValue(forKey: terminal)
          continue
        }
        let backend = UInt64(client.backend)
        let changed = clients.updateValue(backend, forKey: terminal) != backend
        guard changed, permitted(UInt64(client.kind.rawValue)) || (client.kind == .tmux && owns(terminal)) else { continue }
        lost.remove(backend)
        // The helper lists a client's backend in its catalog (mux.backends) too: the two are separate objects, so a tree
        // naming it may come first; it opens once the catalog names its route, whichever came first.
        guard let started = routes[backend] else { uncatalogued[backend] = terminal; continue }
        activate(backend, route: started, terminal: terminal)
      }
    }

    /// A backend a pane's client started, as the catalog names it: opened as spaces (its detached ones restored).
    private func activate(_ backend: UInt64, route started: Route, terminal: UInt64) {
      if let tab = tab(of: terminal), let context = workspace?.hosts.terminals[tab] { origins[backend] = context }
      // Explicit launch restores this server's detached spaces and individual windows.
      let detached = Set(detachedRoutes.filter { $0.route == started }.flatMap { $0.presentation.map(\.id) }
        + detachedWindows.filter { $0.route == started }.map(\.id))
      if !detached.isEmpty { restore(detached); return }
      yielded[started] = nil
      activating.insert(started)
      open(started)
    }

    /// Ends a login hidden as its route's carrier: it closes as a closed tab does.
    func release(carrier tab: UUID) {
      workspace?.onCloseTabs(carriers.release(tab))
    }

    /// A host's login terminal (a typed host's: ssh_opened.terminal) the app shows as its own tab: its native backend's
    /// tree is heard only for what that pane starts (mux_pane.client: tmux -CC), which opens as spaces here.
    @ObservationIgnored private var watching: (terminal: UInt64, tab: UUID, object: AppHelper.Objects.Key?, seen: Bool)?

    func observe(_ terminal: UInt64, tab: UUID, ended: @escaping @MainActor () -> Void) {
      guard !stopped, watching?.terminal != terminal else { return }
      if let tab = watching?.tab { unobserve(tab) }
      watching = (terminal, tab, nil, false)
      assigned[terminal] = tab
      perform { route in
        let listed = try await self.catalog.value.value
        guard let native = listed.backends.first(where: { $0.kind == .native }) else {
          throw HelperFailure(code: "backend_unavailable", message: "No native backend on route \(route)")
        }
        let object = try await Mux.tree(native.id, route: route) { [weak self] heard in
          guard case .state(let value) = heard else { return }
          DispatchQueue.main.async {
            MainActor.assumeIsolated {
              guard let self, !self.stopped, self.epoch == AppHelper.objects.epoch,
                    self.carriers.epoch == nil || self.carriers.epoch == self.epoch,
                    self.route == route, self.watching?.terminal == terminal, self.watching?.tab == tab,
                    self.workspace?.helpers[self.endpoint] === self else { return }
              let tree = Tree(value, backend: native.id)
              guard tree.valid else { return }
              self.trees[Self.route(native)] = tree
              let carried = self.carriers.values[Carriers.Key(epoch: self.epoch, backend: tree.backend, pane: terminal)]
              let shown = self.workspace?.liveTab(tab)
              let released = self.carriers.update(epoch: self.epoch, backend: tree.backend,
                panes: tree.panes[terminal].map { [(terminal, $0.hidden || carried != nil)] } ?? [],
                tabs: shown.map { [terminal: $0] } ?? [:], only: terminal)
              defer { self.workspace?.onCloseTabs(released) }
              if let pane = tree.panes[terminal] {
                // A confirmed handoff carries the login until its origin ends, as upstream's gateways do.
                if pane.hidden || carried != nil { self.workspace?.detachTab(tab) }
                self.watching?.seen = true
                if let workspace = self.workspace { Self.show(tab, in: workspace) }
              } else if self.watching?.seen == true { self.unobserve(tab); ended(); return }
              self.told(tree, only: terminal)
            }
          }
        }
        if self.watching?.terminal == terminal { self.watching?.object = object } else { Mux.close(object, route: route) }
      }
    }

    func unobserve(_ tab: UUID) {
      guard let watched = watching, watched.tab == tab else { return }
      watching = nil
      assigned.removeValue(forKey: watched.terminal)
      if let object = watched.object { Mux.close(object, route: route) }
      if let workspace { Self.show(tab, in: workspace) }
    }

    func observes(_ tab: UUID) -> Bool { watching?.tab == tab }

    /// The pane a tab's view draws, the one rule every open follows: a login another helper observes shows that helper's
    /// terminal once its tree has it (spec "helper interfaces": the local helper talks to the ssh helper, not to the pty it runs in; other
    /// clients of the pane still see plain ssh); any other tab its own pane on its own helper.
    static func target(of tab: UUID, in workspace: Workspace) -> (terminal: UInt64, route: UInt64, epoch: UInt64)? {
      if let observer = workspace.helpers.values.first(where: { $0.watching?.tab == tab && $0.watching?.seen == true }),
         let watched = observer.watching {
        return (watched.terminal, observer.route, observer.epoch)
      }
      guard let owner = workspace.helper(containing: tab),
            let terminal = workspace.spaces.lazy.flatMap(\.tabs).first(where: { $0.id == tab })?.terminal else { return nil }
      return (terminal, owner.route, owner.epoch)
    }

    /// Opens the tab's view on its target.
    static func show(_ tab: UUID, in workspace: Workspace) {
      guard let target = target(of: tab, in: workspace) else { return }
      (TerminalRuntime.shared.views[tab]?.surface as? PaneBackend)?.open(target.terminal, route: target.route, epoch: target.epoch)
    }

    /// `space`'s multiplexer client ended (its pane's client is gone): its views stay, offline.
    func offline(_ space: Space) -> Bool { space.backend.map(lost.contains) == true }

    /// The tabs whose pane runs `backend`'s client (its launchers).
    func sources(_ backend: UInt64) -> [UUID] { clients.filter { $0.value == backend }.keys.compactMap(tab(of:)) }

    /// Whether `tab`'s pane runs a backend's client here (its launcher, hidden while the client runs).
    func controls(_ tab: UUID) -> Bool { clients.keys.contains { self.tab(of: $0) == tab } }

    /// Hiding a carrier removes its presentation, not the route and renderer that carry its backend.
    func retains(_ tab: UUID) -> Bool {
      !stopped && carriers.retains(tab, epoch: AppHelper.objects.epoch)
    }

    /// An explicit disconnect of `tab`: the spaces of the backend whose client it runs are detached (their work keeps
    /// running); a lost transport keeps them instead.
    func disconnect(_ tab: UUID, process: Api.SshProcess? = nil) {
      let backend = clients.first(where: { self.tab(of: $0.key) == tab })?.value
      let nodes = backend.map { backend in owned.filter { $0.backend == backend }.compactMap(\.node) } ?? []
      if let process {
        guard !stopped, let epoch = carriers.epoch, epoch == AppHelper.objects.epoch,
          let terminal = terminal(of: tab), let pane = UInt16(exactly: terminal) else { return }
        let waiting = nodes.map { close($0, policy: .detach) }
        perform { route in
          for task in waiting { await task.value }
          try Task.checkCancellation()
          try await AppHelper.shared.send(Api.Commands.MuxDisconnect.self, .init(pane: pane, process: process), route: route, epoch: epoch)
        }
        return
      }
      for node in nodes { close(node, policy: .detach) }
    }

    /// Reopens the routes holding these detached spaces and shows only the requested ones.
    func restore(_ ids: Set<UUID>) {
      if stopped {
        guard TerminalRuntime.shared.helpers[endpoint] === self else { return }
        let entries = detachedRoutes.compactMap { source -> Detached? in
          guard restoring[source.route] == nil else { return nil }
          var entry = source; entry.presentation.removeAll { !ids.contains($0.id) }
          return entry.presentation.isEmpty ? nil : entry
        }
        guard !entries.isEmpty else { return }
        guard let recovery else { fail(ShownFailure("The original SSH connection cannot be restored.")); return }
        for entry in entries { restoring[entry.route] = entry }
        let generation = restoration
        own(Task {
          defer { for entry in entries { restoring[entry.route] = nil } }
          do {
            try Task.checkCancellation()
            guard TerminalRuntime.shared.stopping == nil, let workspace, restoration == generation, TerminalRuntime.shared.helpers[endpoint] === self,
              workspace === TerminalRuntime.shared.workspace else { throw CancellationError() }
            try await TerminalRuntime.shared.ssh.restore(recovery, entries: entries)
            try Task.checkCancellation()
            guard TerminalRuntime.shared.stopping == nil, restoration == generation, workspace === TerminalRuntime.shared.workspace else { throw CancellationError() }
            for id in ids { forget(id) }
            if detachedRoutes.isEmpty, let id = endpoint.connection,
              TerminalRuntime.shared.helpers[endpoint] === self {
              TerminalRuntime.shared.disconnect(id)
            }
          } catch {
            let names = Set(entries.compactMap { entry in multiplexers.first { UInt64($0.kind.rawValue) == entry.route.mux }?.kind.name }).sorted().joined(separator: ", ")
            if !Task.isCancelled, TerminalRuntime.shared.stopping == nil, restoration == generation, let workspace, workspace === TerminalRuntime.shared.workspace { fail(ShownFailure("Could not restore detached \(names) work. " + error.localizedDescription)) }
          }
        }, retaining: true)
        return
      }
      let requested = Set(detachedRoutes.filter { $0.presentation.contains { ids.contains($0.id) } }.map(\.route)
        + detachedWindows.filter { ids.contains($0.id) }.map(\.route))
      // A dismissal withholds the whole route's tree, including other restored tabs.
      let waiting = dismissals.values.filter { $0.route.map(requested.contains) == true }.map(\.task)
      if !waiting.isEmpty {
        for entry in detachedRoutes {
          if let space = entry.presentation.first(where: { ids.contains($0.id) }) {
            placeholder(entry.route, name: space.name, host: space.hostID)
          }
        }
        var selected: [Route: Set<UUID>] = [:]
        for entry in detachedRoutes {
          let values = Set(entry.presentation.map(\.id)).intersection(ids)
          if !values.isEmpty { selected[entry.route, default: []].formUnion(values) }
        }
        for window in detachedWindows where ids.contains(window.id) {
          placeholder(window.route, name: window.name, host: window.host)
          selected[window.route, default: []].insert(window.id)
        }
        let pending = selected.map { ($0.key, restoreSpaces[$0.key], $0.value) }
        let generation = restoration
        own(Task {
          for task in waiting { await task.value }
          guard !Task.isCancelled else { return }
          let pending = pending.filter { self.restoration == generation && self.restoreSpaces[$0.0] == $0.1 }
          let selected = pending.flatMap { $0.2 }
          if !selected.isEmpty { self.restore(Set(selected)) }
          for (route, _, _) in pending { self.restored(route) }
        }, retaining: true)
        return
      }
      for window in detachedWindows where ids.contains(window.id) {
        if let failure = missingWindows[window.id] {
          fail(failure)
          continue
        }
        guard restoringWindows.insert(window.id).inserted else { continue }
        placeholder(window.route, name: window.name, host: window.host)
        let previous = restoreTails[window.route]
        let task = perform { route in
          var complete = false
          defer {
            if !Task.isCancelled {
              self.restoreRequests.removeValue(forKey: window.id)
              self.restoreRequestsChanged()
              self.restoringWindows.remove(window.id)
              self.restored(window.route)
              if complete {
                self.forget(window.id)
                self.restoreViews()
              }
            }
          }
          do {
            // Shown again by its multiplexer, as the old engine placed a retained view in a workspace.
            try await Mux.send(Api.Commands.MuxDetach.self, .init(node: try Mux.node(window.node), detached: false), route: route, epoch: self.epoch)
          } catch {
            if let failure = error as? HelperFailure, failure.code == "missing" { self.missingWindows[window.id] = failure }
            throw error
          }
          try Task.checkCancellation()
          self.open(window.route)
          await self.subscribing[window.route]?.task.value
          guard !self.stopped, self.observations[window.route] != nil else { throw LinkError.lost }
          await self.published()
          await previous?.value
          try Task.checkCancellation()
          complete = true
        }
        restoreTails[window.route] = task
        restoreRequests[window.id] = (window.route, window.node, task)
        restoreRequestsChanged()
      }
      for var entry in detachedRoutes where restoring[entry.route] == nil {
        entry.presentation.removeAll { !ids.contains($0.id) }
        if let space = entry.presentation.first {
          placeholder(entry.route, name: space.name, host: space.hostID)
          reopen(entry)
        }
      }
    }

    /// Restored tabs show what they showed when they were detached or the app quit (Files on a commit, chat, the
    /// terminal). Only this helper's: another host's tabs may still be offline, where a view cannot load yet.
    private func restoreViews() {
      TerminalRuntime.shared.files.restoreViews(present: Set(owned.flatMap(\.tabs).map(\.id)))
    }

    private func placeholder(_ route: Route, name: String, host: HostID) {
      guard let workspace, restoreSpaces[route] == nil,
        !owned.contains(where: { $0.structured && $0.backend.flatMap { routes[$0] } == route })
      else { return }
      var tab = TerminalTab(directory: workspace.defaultDirectory)
      tab.isConnecting = true
      var space = Space(name: name, tab: tab)
      space.hostID = host
      space.remote = endpoint.connection
      restoreSpaces[route] = space.id
      workspace.addSpace(space)
    }

    private func restored(_ route: Route) {
      guard restoring[route] == nil, !restoreRequests.values.contains(where: { $0.route == route }),
        let space = restoreSpaces.removeValue(forKey: route) else { return }
      workspace?.updateLayout { next in
        if let index = next.spaces.firstIndex(where: { $0.id == space }) { next.removeSpace(at: index) }
      }
    }

    private func restoreRequestsChanged() {
      let routes = Set(restoreRequests.values.map(\.route))
      restoringRoutes.withLock { $0 = routes }
    }

    private func cancel(_ id: UUID) {
      guard let request = restoreRequests.removeValue(forKey: id) else { return }
      restoreRequestsChanged()
      request.task.cancel()
      restoringWindows.remove(id)
      restored(request.route)
      perform { route in try await Mux.send(Api.Commands.MuxDetach.self, .init(node: try Mux.node(request.node), detached: true), route: route, epoch: self.epoch) }
    }

    func forget(_ id: UUID) {
      cancel(id)
      missingWindows.removeValue(forKey: id)
      if let window = detachedWindows.first(where: { $0.id == id }) {
        forgottenWindows.insert(id)
        detachedWindows.removeAll { $0.id == id }
        if trees[window.route]?.nodes[window.node] != nil, window.parent == nil {
          perform { route in try await Mux.send(Api.Commands.MuxKill.self, .init(node: try Mux.node(window.node)), route: route, epoch: self.epoch) }
        }
      }
      for index in detachedRoutes.indices { detachedRoutes[index].presentation.removeAll { $0.id == id } }
      detachedRoutes.removeAll { $0.presentation.isEmpty }
    }

    /// Its helper ended and a new one starts: none of this helper's ids (routes, nodes) names anything there, so no view
    /// or detached entry keyed by them is carried to the next workspace (the new helper reuses the numbers).
    /// `route` as the next connection finds it: one an older build saved, opened here, by its server's own key.
    private func lasting(_ route: Route) -> Route {
      guard Self.savedByOlderHelper(route), let id = routes.first(where: { $0.value == route })?.key,
        let target = backends.first(where: { UInt64($0.id) == id })?.target else { return route }
      return Route(mux: route.mux, key: target)
    }

    /// Whether a saved route names its tmux server by 0.1.11's helper's key (`tmux-reopen:{json}`, `control:pid:start`),
    /// which this helper does not read (its keys are `tmux/<hex>`).
    static func savedByOlderHelper(_ route: Route) -> Bool {
      route.mux == UInt64(Api.MuxKind.tmux.rawValue) && UInt16(route.key) == nil && !route.key.hasPrefix("tmux/")
    }

    func forgetIDs() {
      (identity, routes, restoring, detachedRoutes) = ([:], [:], [:], [])
    }

    /// Its helper ended under it (a restart follows): every pane it ran ended with it. Its tabs keep their last
    /// screen, read-only as `markGone` leaves them, and name no node any more: a new helper numbers its nodes anew, so a
    /// kept number would name another pane to close, show or type into. What was typed and held for them goes.
    func endTabs() {
      guard let workspace else { return }
      let mine = Set(owned.map(\.id))
      var ended: [UUID] = []
      workspace.updateLayout { next in
        for index in next.spaces.indices where mine.contains(next.spaces[index].id) {
          next.spaces[index].updateTabs { tab in
            guard tab.terminal != nil else { return }
            tab.terminal = nil; tab.gone = true; tab.isConnecting = false
            ended.append(tab.id)
          }
        }
      }
      for tab in ended {
        let view = TerminalRuntime.shared.views[tab]
        (view?.surface as? PaneBackend)?.dropHeld()
      }
    }

    func isRestoring(_ id: UUID) -> Bool {
      pendingSpaces.contains(id) || restoringWindows.contains(id) || restoring.values.contains { $0.presentation.contains { $0.id == id } }
    }

    /// tmux's oldest window group takes the native session key ($N), the others group:<uuid>. After the
    /// oldest window closes, a fresh helper can give $N to a different group. Match the saved spaces by
    /// their surviving windows before publishing the tree, or a reconnect waits forever for the old key.
    private func matchRestoredGroups(_ tree: Tree, entry: inout Detached) {
      guard entry.route.mux == UInt64(Api.MuxKind.tmux.rawValue) else { return }
      let sessions = tree.tree.sessions.filter { !$0.detached }
      let live = Set(sessions.compactMap { $0.target.flatMap { entry.nodes[$0] } })
      let required = Set(entry.presentation.filter { $0.node != nil }.map(\.id))
      guard !required.isSubset(of: live) else { return }

      var owners: [UUID: UUID] = [:]
      for space in entry.presentation {
        for window in space.containers where !window.gone { owners[window.id] = space.id }
      }
      // A space's windows can be in several groups now (moved by another client): the one that has its key keeps it,
      // else the one with most of its windows. The others are spaces of their own.
      var best: [UUID: (key: String, kept: Bool, windows: Int)] = [:]
      for session in sessions {
        guard let key = session.target, key.hasPrefix("$") || key.hasPrefix("group:") else { continue }
        let shown = session.windows.compactMap { window -> UUID? in
          guard !window.detached, let target = window.target, let id = entry.nodes[target] else { return nil }
          return owners[id]
        }
        guard let space = shown.first, shown.allSatisfy({ $0 == space }) else { continue }
        let kept = entry.nodes[key] == space
        if let other = best[space], other.kept || !kept && other.windows >= shown.count { continue }
        best[space] = (key, kept, shown.count)
      }
      let matches = Dictionary(best.map { ($0.value.key, $0.key) }, uniquingKeysWith: { first, _ in first })
      // Only a one-to-one match can change a space's identity. Pane and window keys stay untouched.
      let ids = Set(matches.values)
      guard required.isSubset(of: ids) else { return }
      for (key, id) in entry.nodes where ids.contains(id) && matches[key] == nil {
        entry.nodes[key] = nil
        identity[Key(route: entry.route, entity: .node(key))] = nil
      }
      for (key, id) in matches {
        entry.nodes[key] = id
        identity[Key(route: entry.route, entity: .node(key))] = id
      }
    }

    /// Whether a restore waits only for saved spaces the server's newest tree does not have as they were: every
    /// terminal answered for, but a space's windows joined another's or are all detached there.
    var restoresPartly: Bool { !incomplete.isEmpty }
    private var incomplete: [Route: Set<UUID>] {
      unmatched.compactMapValues { ids in
        let left = ids.subtracting(pendingSpaces)
        return left.count == ids.count ? left : nil
      }.filter { restoring[$0.key] != nil && trees[$0.key] != nil }
    }

    /// Shows what the server has instead of waiting on for `incomplete`: those saved spaces go (their tabs are in the
    /// spaces that have them now, or among the detached windows). Returns them.
    func finishPartly() -> Set<UUID> {
      var dropped: Set<UUID> = []
      for (route, ids) in incomplete {
        guard var entry = restoring[route], let tree = trees[route], let workspace else { continue }
        let selected = workspace.selectedSpace, active = workspace.activeTab?.id
        let leaving = entry.presentation.filter { ids.contains($0.id) }
        entry.presentation.removeAll { ids.contains($0.id) }
        for (key, id) in entry.nodes where ids.contains(id) { identity[Key(route: route, entity: .node(key))] = nil }
        // Their terminals are the server's to place now: left in the saved view, `apply` would take them for closed ones.
        let nodes = ids.union(leaving.flatMap(\.containers).map(\.id)).union(leaving.flatMap(\.tabs).map(\.id))
        entry.nodes = entry.nodes.filter { !nodes.contains($0.value) }
        unmatched[route] = nil
        restoring[route] = entry.presentation.isEmpty ? nil : entry
        do { try apply(tree, route: route) } catch { fail(error); continue }
        dropped.formUnion(ids)
        workspace.updateLayout { next in
          next.spaces.removeAll { ids.contains($0.id) }
          guard let selected, ids.contains(selected) || next.selectedSpace == nil else { return }
          next.selectedSpace = next.spaces.first { $0.tabs.contains { $0.id == active } }?.id ?? next.spaces.first?.id
        }
        restored(route)
        diagnostic("Helper restore shows the server's own spaces: route=\(route.mux), dropped=\(ids.count)")
      }
      return dropped
    }

    private func reopen(_ entry: Detached) {
      let route = entry.route
      unmatched[route] = nil
      for (key, value) in entry.nodes {
        identity[Key(route: route, entity: .node(key))] = value
      }
      restoring[route] = entry
      opening.removeValue(forKey: route)?.cancel()
      subscribing.removeValue(forKey: route)?.task.cancel()
      if let object = observations.removeValue(forKey: route) { Mux.close(object, route: self.route) }
      open(route)
    }

    func restoreDetached(_ entries: [Detached]) {
      detachedRoutes = entries
      for entry in entries { reopen(entry) }
    }

    func detachSpace(_ space: Space) {
      guard let node = space.node, !space.containers.isEmpty else { return }
      close(node, policy: .detach)
    }

    func create(_ parent: UInt64, in space: Space?, splitting split: Workspace.NativeSplitPlacement? = nil) {
      guard !stopped, let space, let backend = space.backend, !lost.contains(backend), let route = routes[backend] else { return }
      // A new space (created under the backend) or window shows at once as connecting; the next tree replaces it
      // keeping its ids, an error removes it.
      let newSpace = split == nil && parent == backend ? addSpacePlaceholder(after: space) : nil
      let placeholder = newSpace == nil && !space.containers.isEmpty ? addPlaceholder(to: space, splitting: split) : nil
      let selected = workspace?.activeTab?.id, asked = focused[route, default: 0]
      // Counted before the request so no tree applies (and drops the placeholder) in between.
      creating[route, default: 0] += 1
      // A creation focuses what it creates: that is this app's focus, not another client's.
      focusing[route, default: 0] += 1
      let operation = System.uuid()
      operations += 1
      let task = Task {
        defer {
          creations[route]?.removeValue(forKey: operation)
          if creations[route]?.isEmpty == true { creations.removeValue(forKey: route) }
          creating[route, default: 0] -= 1
          if !stopped, creating[route] == 0, let tree = trees[route] {
            do { try apply(tree, route: route) } catch { fail(error) }
          }
          // Native creation changes focus; a later selection wins after its identities are published. So does the
          // selection kept when a focus request went out after the creation.
          if !stopped, let workspace, workspace.activeTab?.id != selected || focused[route, default: 0] != asked,
            workspace.current?.backend == backend, let terminal = workspace.activeTab?.terminal
          {
            focus(terminal)
          }
          settled(route)
          operations -= 1
        }
        do {
          await shutdown?.value
          try Task.checkCancellation()
          if external(backend), newSpace == nil, let anchor = space.activeTab?.terminal {
            do { try await Mux.send(Api.Commands.MuxFocus.self, .init(pane: try Mux.node(anchor)), route: self.route, epoch: self.epoch) } catch let failure as HelperFailure where failure.code == "expired" {
              // Its anchor ended meanwhile: the user's creation did not happen, so it fails as one (fail() skips expired).
              throw HelperFailure(code: "missing", message: "The tab could not be created: the pane it was to open beside has ended.")
            }
          }
          try Task.checkCancellation()
          // A multiplexer server knows its focused pane's directory (old app: tmux -c #{pane_current_path}).
          let directory = external(backend) ? nil : space.activeTab?.directory
          let created = try await Mux.send(Api.Commands.MuxCreate.self, .init(parent: try Mux.node(parent), directory: directory.map { Array($0.utf8) }), route: self.route, epoch: self.epoch)
          let terminal = UInt64(created.pane)
          await published()
          // A window dismissed while pending: the server's window is detached (kept running, listed), never shown.
          if let placeholder, dismissed.remove(placeholder) != nil {
            unseen.insert(terminal)
            closing.insert(terminal)
            detaching.insert(terminal)
            return
          }
          if !stopped, newSpace == nil { selections[terminal] = (space.id, placeholder == nil ? split : nil) }
          if let newSpace, let tab = workspace?.spaces.first(where: { $0.id == newSpace })?.tabs.first {
            assigned[terminal] = tab.id
            adoptedSpaces[terminal] = newSpace
          }
          // Selection, drafts and chat follow the ids the connecting window showed.
          if let placeholder, let tab = owned.flatMap(\.containers).first(where: { $0.id == placeholder })?.terminals.first {
            assigned[terminal] = tab.id
            adopted[terminal] = placeholder
          }
        } catch {
          if let placeholder { _ = dismiss(placeholder) }
          if let newSpace {
            pendingSpaces.remove(newSpace)
            workspace?.updateLayout { $0.spaces.removeAll { $0.id == newSpace } }
          }
          if !stopped { fail(error) }
        }
      }
      own(task)
      creations[route, default: [:]][operation] = task
    }

    /// A connecting space after `space`'s server's spaces, selected like the server's new focused session.
    private func addSpacePlaceholder(after space: Space) -> UUID {
      var tab = TerminalTab(directory: space.activeTab?.directory ?? workspace?.defaultDirectory ?? "/")
      tab.isConnecting = true
      var placeholder = Space(name: Workspace.nextSpaceName(in: workspace?.spaces ?? []), tab: tab, usesDirectoryName: true)
      placeholder.backend = space.backend
      placeholder.remote = space.remote
      pendingSpaces.insert(placeholder.id)
      placeholder.hostID = space.hostID
      workspace?.updateLayout { next in
        let last = next.spaces.lastIndex { $0.backend == space.backend && $0.remote == space.remote }
        next.spaces.insert(placeholder, at: last.map { $0 + 1 } ?? next.spaces.endIndex)
        next.selectedSpace = placeholder.id
      }
      return placeholder.id
    }

    private func addPlaceholder(to space: Space, splitting split: Workspace.NativeSplitPlacement?) -> UUID {
      var tab = TerminalTab(directory: space.activeTab?.directory ?? workspace?.defaultDirectory ?? "/")
      tab.isConnecting = true
      var arrangement = PaneArrangement(tab: tab)
      arrangement.panes = [Pane(id: tab.id, tabs: [tab])]
      arrangement.layout = .pane(tab.id)
      arrangement.focusedPane = tab.id
      let container = ContainerTab(id: System.uuid(), node: 0, name: "", arrangement: arrangement)
      placeholders.insert(container.id)
      workspace?.updateLayout { next in
        guard let s = next.spaces.firstIndex(where: { $0.id == space.id }) else { return }
        next.spaces[s].containers.append(container)
        let windows = next.spaces[s].containers.map(\.id), near = next.spaces[s].selectedContainer
        next.spaces[s].presentation?.reconcile(windows, near: near)
        next.spaces[s].selectedContainer = container.id
        // The new window is the active one at once, as the old native new window was.
        if split?.apply(to: &next, createdTab: tab.id) != true { next.selectTab(tab.id) }
      }
      return container.id
    }

    /// Removes a pending window (by its id or its tab's); false when `id` is not a placeholder.
    func dismiss(_ id: UUID) -> Bool {
      if let route = restoreSpaces.first(where: { route, space in
        space == id || workspace?.spaces.first(where: { $0.id == space })?.tabs.contains(where: { $0.id == id }) == true
      })?.key {
        if restoring.removeValue(forKey: route) != nil {
          subscribing.removeValue(forKey: route)?.task.cancel()
          if let object = observations.removeValue(forKey: route) { Mux.close(object, route: self.route) }
        }
        for id in restoreRequests.filter({ $0.value.route == route }).map(\.key) { cancel(id) }
        restored(route)
        return true
      }
      guard let workspace,
        let container = owned.flatMap(\.containers).first(where: {
          placeholders.contains($0.id) && ($0.id == id || $0.terminals.contains { $0.id == id })
        })
      else { return false }
      placeholders.remove(container.id)
      dismissed.insert(container.id)
      for id in [container.id] + container.terminals.map(\.id) { renaming.removeValue(forKey: id) }
      workspace.updateLayout { next in
        for s in next.spaces.indices where next.spaces[s].containers.contains(where: { $0.id == container.id }) {
          next.spaces[s].containers.removeAll { $0.id == container.id }
          let windows = next.spaces[s].containers.map(\.id)
          if next.spaces[s].selectedContainer == container.id { next.spaces[s].selectedContainer = windows.last }
          let selected = next.spaces[s].selectedContainer
          next.spaces[s].presentation?.reconcile(windows, near: selected)
        }
      }
      return true
    }

    /// Panes of structured spaces render the grid their server keeps (another client may hold it smaller) and report the
    /// cells they could show, so the server can grow back; others follow their own view's size.
    func constrain(_ tab: TerminalTab) {
      guard let terminal = tab.terminal, let view = TerminalRuntime.shared.views[tab.id] else { return }
      let structured = owned.contains { $0.structured && $0.tabs.contains { $0.id == tab.id } }
      let size = structured ? pane(terminal).map { (cols: $0.cols, rows: $0.rows) } : nil
      view.reportAvailable = size == nil ? nil : { [weak self] _, _ in
        guard let self else { return }
        self.operations += 1
        DispatchQueue.main.async { [weak self] in
          guard let self else { return }
          defer { self.operations -= 1 }
          guard !self.stopped, let container = self.owned.flatMap(\.containers).first(where: {
            $0.terminals.contains { $0.terminal == terminal }
          }) else { return }
          var sizes: [UUID: CGSize] = [:]
          @MainActor func measure(_ layout: PaneLayout) -> CGSize? {
            let id: UUID = switch layout {
            case .pane(let id), .split(let id, _, _, _): id
            }
            if let size = sizes[id] { return size }
            let size: CGSize
            switch layout {
            case .pane(let id):
              guard let tab = container.arrangement.panes.first(where: { $0.id == id })?.activeTab,
                let available = TerminalRuntime.shared.views[tab.id]?.availableSize else { return nil }
              size = available
            case .split(_, let axis, let first, let second):
              guard let a = measure(first), let b = measure(second) else { return nil }
              size = axis == .columns
                ? CGSize(width: a.width + b.width + 1, height: max(a.height, b.height))
                : CGSize(width: max(a.width, b.width), height: a.height + b.height + 1)
            }
            sizes[id] = size
            return size
          }
          guard measure(container.arrangement.layout) != nil else { return }
          @MainActor func resize(_ layout: PaneLayout, at origin: CGPoint) {
            switch layout {
            case .pane(let id):
              guard let size = sizes[id],
                let terminal = container.arrangement.panes.first(where: { $0.id == id })?.activeTab?.terminal else { return }
              self.resize(terminal, to: (
                cols: UInt16(clamping: max(1, Int(origin.x + size.width) - Int(origin.x))),
                rows: UInt16(clamping: max(1, Int(origin.y + size.height) - Int(origin.y)))))
            case .split(_, let axis, let first, let second):
              guard let size = measure(first) else { return }
              resize(first, at: origin)
              resize(second, at: CGPoint(x: origin.x + (axis == .columns ? size.width + 1 : 0),
                                        y: origin.y + (axis == .rows ? size.height + 1 : 0)))
            }
          }
          resize(container.arrangement.layout, at: .zero)
        }
      }
      view.tmuxGrid = size.map { CGSize(width: Double($0.cols), height: Double($0.rows)) }
    }

    /// A pane view's grid (mux.resize), as one of this workspace's operations: what waits for the workspace to settle
    /// waits for its size too. An offline backend's pane (its transport lost or its grant withdrawn) reports nothing: there is
    /// no pane there to size, so the helper (or the lost route) could only refuse it, as an error the user never caused.
    func resize(_ terminal: UInt64, to size: (cols: UInt16, rows: UInt16)) {
      guard owned.first(where: { $0.tabs.contains { $0.terminal == terminal } }).map({ offline($0) }) != true,
        available[terminal].map({ $0 != size }) ?? true else { return }
      available[terminal] = size
      perform { route in
        try await Mux.send(Api.Commands.MuxResize.self, .init(node: try Mux.node(terminal), cols: size.cols, rows: size.rows), route: route, epoch: self.epoch)
      }
    }

    func focus(_ node: UInt64) {
      let route = owned.first { space in
        space.node == node || space.containers.contains { $0.node == node } || space.tabs.contains { $0.terminal == node }
      }?.backend.flatMap { routes[$0] }
      let previous = route.flatMap { trees[$0]?.tree }
      let leaf = owned.flatMap(\.tabs).contains { $0.terminal == node }
      if leaf { focusTargets[node, default: 0] += 1 }
      if let route {
        if focusing[route, default: 0] == 0 { focusSeen[route] = [] }
        focusing[route, default: 0] += 1; focused[route, default: 0] += 1
      }
      let task = perform { route in
        try await Mux.send(Api.Commands.MuxFocus.self, .init(pane: try Mux.node(node)), route: route, epoch: self.epoch)
        await self.published()
      }
      own(Task {
        await task.value
        if leaf {
          focusTargets[node, default: 1] -= 1
          if focusTargets[node] == 0 { focusTargets.removeValue(forKey: node) }
        }
        if let route { settled(route, unchanged: previous, leaf: leaf, node: node) }
      })
    }

    /// Focus updates held during our requests become authoritative when the requests settle.
    private func settled(_ route: Route, unchanged: Api.MuxTree? = nil, leaf: Bool = false, node: UInt64? = nil) {
      focusing[route, default: 1] -= 1
      guard !stopped, focusing[route, default: 0] == 0, creating[route, default: 0] == 0, let tree = trees[route] else { return }
      // A server focus that did not move since this app asked for it (a refused or failed focus moves nothing, and the
      // tree with a space's or window's new focus can be applied after the request's reply) is the focus from before the
      // app's selection, however late its tree was read: no other client's change, so it must not take the selection
      // back. A space or window focus leaves the terminal to the server: once its tree comes, the app follows it.
      // Not when the request was applied (a focus under the node it asked for came) and the focus has since left that node:
      // another client moved it back. A focus the server moved on its own meanwhile (a closed window's) is no such sign.
      let seen = focusSeen.removeValue(forKey: route) ?? []
      let movedBack = node.map { node in
        seen.contains { tree.under($0, node) } && !(tree.focus.map { tree.under($0, node) } ?? false)
      } ?? false
      let stale = !movedBack && (unchanged.map { $0.focus == tree.tree.focus } ?? false)
      lastFocus[route] = stale ? tree.focus : workspace?.activeTab?.terminal
      // A space or window focus the user has since left (another space chosen while it waited behind a creation):
      // the terminal the server focused for it is this app's own stale request, not another client's change. Keep
      // the selection, and give the server the terminal the user chose instead.
      if !leaf, let node, let active = workspace?.activeTab, known(node), !selection(active.id, isUnder: node) {
        lastFocus[route] = tree.focus
        if let terminal = active.terminal, terminal != tree.focus,
          owned.contains(where: { $0.backend == tree.backend && $0.tabs.contains { $0.id == active.id } })
        { focus(terminal) }
      }
      do { try apply(tree, route: route) } catch { fail(error) }
    }

    /// Whether `node` still names a space, window or terminal this app shows (a moved window can get a new one).
    private func known(_ node: UInt64) -> Bool {
      owned.contains { space in
        space.node == node || space.containers.contains { $0.node == node } || space.tabs.contains { $0.terminal == node }
      }
    }

    /// Whether the tab is in the space or window `node`, or is that terminal.
    private func selection(_ tab: UUID, isUnder node: UInt64) -> Bool {
      owned.contains { space in
        guard space.tabs.contains(where: { $0.id == tab }) else { return false }
        return space.node == node || space.tabs.contains { $0.id == tab && $0.terminal == node }
          || space.containers.contains { $0.node == node && $0.terminals.contains { $0.id == tab } }
      }
    }

    @discardableResult
    func resize(_ divider: UUID, fraction: Double) -> Bool {
      guard let split = dividers[divider] else { return false }
      perform { route in
        try await Mux.send(Api.Commands.MuxResizeSplit.self, .init(window: split.window, divider: split.divider, ratio: fraction), route: route, epoch: self.epoch)
      }
      return true
    }

    enum Target {
      case node(UInt64)
      case item(UUID)
    }

    @discardableResult
    func move(_ target: Target, parent: Target, before: Target?, select: Bool = false) -> Bool {
      let resolve: (Target) -> UInt64? = { target in
        switch target {
        case .node(let node): node
        case .item(let id): Self.target(id, in: self.owned)
        }
      }
      let source = owned.first { space in
        switch target {
        case .node(let node): space.node == node || space.containers.contains { $0.node == node }
        case .item(let id): space.id == id || space.containers.contains { $0.id == id }
        }
      }
      let waiting = source?.backend.flatMap { routes[$0] }.flatMap { creations[$0] }.map { Array($0.values) } ?? []
      let departure = source.flatMap { placing[$0.id] }
      let placement: Task<Void, Never>?
      switch parent {
      case .node: placement = nil
      case .item(let id):
        guard owned.contains(where: { $0.id == id && $0.node != nil }) || placing[id] != nil else { return false }
        placement = placing[id]
      }
      let window = detachedWindows.first { $0.node == resolve(target) }?.id
      let moved = source?.containers.first { container in
        switch target {
        case .node(let node): container.node == node
        case .item(let id): container.id == id
        }
      }
      // A moved window keeps its id when it gets a new key where it went: until the move is
      // answered (its tree applied by then), not after.
      let adopting = moved.flatMap { moved in moved.terminals.first?.terminal.map { (terminal: $0, id: moved.id) } }
      if let adopting { adopted[adopting.terminal] = adopting.id }
      let selected: UUID? = select ? moved?.id : nil
      let focused = workspace?.activeTab?.id
      let route = selected.flatMap { _ in source?.backend.flatMap { routes[$0] } }
      if let route { focusing[route, default: 0] += 1 }
      perform(moving: true) { link in
        defer {
          if let window { self.restoringWindows.remove(window) }
          if let route { self.settled(route) }
          if let adopting, self.adopted[adopting.terminal] == adopting.id { self.adopted.removeValue(forKey: adopting.terminal) }
        }
        // A provisional source must settle before another move can consume its native identity.
        await departure?.value
        await placement?.value
        for task in waiting { await task.value }
        guard let node = resolve(target), let parent = resolve(parent),
          before == nil || before.flatMap(resolve) != nil else { throw CancellationError() }
        try await Mux.send(Api.Commands.MuxMove.self, .init(node: try Mux.node(node), parent: try Mux.node(parent),
                                                            before: try before.flatMap(resolve).map(Mux.node)), route: link, epoch: self.epoch)
        await self.published()
        if let selected, self.workspace?.activeTab?.id == focused {
          try await Mux.send(Api.Commands.MuxFocus.self, .init(pane: try Mux.node(node)), route: link, epoch: self.epoch)
          await self.published()
          for (route, tree) in self.trees where tree.nodes[node] != nil { try self.apply(tree, route: route) }
          if self.workspace?.activeTab?.id == focused { self.workspace?.selectContainer(selected) }
        }
        if let window { self.forget(window) }
      }
      return true
    }

    /// The tree that shows `terminal` outside `space` selects it there if `space` is still selected.
    func follow(_ terminal: UInt64, from space: UUID) {
      following[terminal] = space
    }

    /// Partial moves are published by the owning backend; moving a leaf must not remove its whole window.
    func relocate(_ node: UInt64, to place: Place, optional: Bool = false) {
      relocating[node] = perform(moving: true) { route in
        defer { self.relocating.removeValue(forKey: node) }
        do {
          try await self.place(node, place, route: route)
          await self.published()
        } catch let failure as HelperFailure where optional && failure.code == "unsupported" {
          self.following.removeValue(forKey: node)
        }
      }
    }

    /// A node to `place` (mux.move into its backend or its session, named as the space; mux.detach to show it again).
    private func place(_ node: UInt64, _ place: Place, route: UInt64) async throws {
      let id = try Mux.node(node)
      let tree = trees.values.first { $0.nodes[node] != nil }
      if let tree, kind(of: tree.backend)?.kind == .tmux {
        switch place {
        case .restore, .extract: throw Mux.unsupported("Tmux keeps split terminals in their native window.")
        case .workspace: break
        }
      }
      let detached = trees.values.contains { $0.tree.detached.contains { $0.id == id } }
      switch place {
      case .restore:
        try await Mux.send(Api.Commands.MuxDetach.self, .init(node: id, detached: false), route: route, epoch: self.epoch)
      case .workspace where detached:
        try await Mux.send(Api.Commands.MuxDetach.self, .init(node: id, detached: false), route: route, epoch: self.epoch)
      case .workspace(let label):
        guard let tree else { throw Mux.unsupported("Placing a node no tree shows") }
        // Put into its backend, the window (or the lone window's pane) is a session of its own, named as the space.
        try await Mux.send(Api.Commands.MuxMove.self, .init(node: id, parent: try Mux.node(tree.backend), name: label), route: route, epoch: self.epoch)
      case .extract(let label):
        // A pane out of its window: a workspace of its own on its backend.
        guard let tree, tree.nodes[node]?.kind == .pane,
          let window = tree.nodes[node]?.parent, tree.nodes[window]?.parent != nil else { throw Mux.unsupported("Extracting a pane no tree shows") }
        try await Mux.send(Api.Commands.MuxMove.self, .init(node: id, parent: try Mux.node(tree.backend), name: label), route: route, epoch: self.epoch)
      }
    }

    /// Moves a window (by its node or its only terminal) into a new space of its session. It shows there at once and
    /// keeps its ids when the server's tree moves it; a refused move shows the server's state again. `select`: show the
    /// new space (a user's move); otherwise only when it holds the active terminal.
    func place(_ node: UInt64, inNewSpace label: String, select: Bool = false, optional: Bool = false) {
      guard let workspace,
        let origin = owned.first(where: { $0.containers.contains { $0.node == node || $0.terminals.contains { $0.terminal == node } } }),
        let window = origin.containers.first(where: { $0.node == node || $0.terminals.contains { $0.terminal == node } }),
        // A window still moving (its space pending) leaves the server space it left first.
        let from = origin.node ?? window.terminals.lazy.compactMap({ $0.terminal.flatMap { self.movedFrom[$0] } }).first
      else {
        let window = detachedWindows.first { $0.node == node }?.id
        perform(moving: true) { route in
          defer { if let window { self.restoringWindows.remove(window) } }
          try await self.place(node, .workspace(label), route: route)
          await self.published()
          if let window { self.forget(window) }
        }
        return
      }
      if window.node != node, window.terminals.count > 1 {
        if select || workspace.activeSurfaceID == window.terminals.first(where: { $0.terminal == node })?.id {
          follow(node, from: origin.id)
        }
        relocate(node, to: .extract(label), optional: optional)
        return
      }
      guard let first = window.terminals.first else { return }
      var moved = Space(name: label, tab: first)
      let departure = placing[origin.id]
      moved.backend = origin.backend
      moved.remote = origin.remote
      pendingSpaces.insert(moved.id)
      moved.containers = [window]
      moved.hostID = workspace.loggedHost(moved) ?? origin.hostID
      moved.selectedContainer = window.id
      let terminals = window.terminals.compactMap(\.terminal)
      for terminal in terminals {
        adoptedSpaces[terminal] = moved.id
        movedFrom[terminal] = from
      }
      let selected = select || workspace.activeSurfaceID.map { active in window.terminals.contains { $0.id == active } } == true
      workspace.updateLayout { next in
        guard let s = next.spaces.firstIndex(where: { $0.id == origin.id }) else { return }
        next.spaces[s].containers.removeAll { $0.id == window.id }
        if next.spaces[s].selectedContainer == window.id { next.spaces[s].selectedContainer = next.spaces[s].containers.first?.id }
        let windows = next.spaces[s].containers.map(\.id), near = next.spaces[s].selectedContainer
        next.spaces[s].presentation?.reconcile(windows, near: near)
        next.spaces.insert(moved, at: s + 1)
        if next.spaces[s].containers.isEmpty { next.spaces.remove(at: s) }
        self.pendingSpaces.remove(origin.id)
        if selected { next.selectedSpace = moved.id }
      }
      if stopped { return }
      confirming.insert(moved.id)
      let focused = workspace.activeSurfaceID
      let route = origin.backend.flatMap { routes[$0] }
      if selected, let route { focusing[route, default: 0] += 1 }
      var complete = false
      let task = perform(moving: true) { link in
        await departure?.value
        try Task.checkCancellation()
        try await self.place(node, .workspace(label), route: link)
        await self.published()
        try Task.checkCancellation()
        guard !self.stopped else { throw CancellationError() }
        self.confirming.remove(moved.id)
        if let route, let tree = self.trees[route] { try self.apply(tree, route: route) }
        if selected, let focused, self.workspace?.activeSurfaceID == focused,
          let container = self.owned.flatMap(\.containers).first(where: { $0.terminals.contains { $0.id == focused } })
        {
          try await Mux.send(Api.Commands.MuxFocus.self, .init(pane: try Mux.node(container.node)), route: link, epoch: self.epoch)
          await self.published()
        }
        complete = true
      }
      placing[moved.id] = task
      if optional { hostMoves[moved.id] = from }
      own(Task {
        await task.value
        self.placing.removeValue(forKey: moved.id)
        self.hostMoves.removeValue(forKey: moved.id)
        self.confirming.remove(moved.id)
        if !self.stopped, !complete {
          for terminal in terminals where self.adoptedSpaces[terminal] == moved.id {
            self.adoptedSpaces.removeValue(forKey: terminal)
            self.movedFrom.removeValue(forKey: terminal)
          }
          self.pendingSpaces.remove(moved.id)
          self.workspace?.updateLayout { $0.spaces.removeAll { $0.id == moved.id } }
          if let route, let tree = self.trees[route] {
            do { try self.apply(tree, route: route) } catch { self.fail(error) }
          }
        }
        if selected, let route {
          if self.stopped { self.focusing[route, default: 1] -= 1 }
          else { self.settled(route) }
        }
      })
    }

    /// The pane directory each tab last took from its server (`MuxPane.cwd`).
    private var serverDirectories: [UUID: String] = [:]

    /// The agent a terminal's topology binding says runs in it, named from its executable, its name and its window's,
    /// as the phone names it (`MobileTabs.agent(of:)`); nil without one.
    private static func agentName(_ pane: Api.MuxPane, window: String?) -> String? {
        pane.agent.map { TerminalTab.agent(named: [$0.app, pane.title, window]) }
    }

    /// A tab's directory as a topology gives it: the server's pane directory when that changed since the tab last took
    /// it. A shell's own report (OSC 7, `Workspace.updateTab`) after a `cd` is newer than the directory tmux gave the
    /// helper's earlier read (tmux tells a control client of no directory change), so an unchanged one keeps it.
    private func serverDirectory(_ tab: TerminalTab, _ server: String?) -> String {
      guard let server else { return tab.directory }
      if serverDirectories.count > 4096 { serverDirectories.removeAll() }
      guard serverDirectories.updateValue(server, forKey: tab.id) != server else { return tab.directory }
      return server
    }

    /// The saved view's tabs whose terminals the server no longer has (closed there while the app was away) stay where
    /// they were, marked gone (`TerminalTab.gone`): read-only, with what they showed (their output, transcript, Files
    /// view), until closed. The server is never asked about them: their old ids could name other nodes now, so a gone
    /// tab has no terminal and gets a window of its own with no server node (`ContainerTab.goneNode`), and a space with
    /// nothing left on the server keeps no session node. The topology's spaces then carry them (`apply`).
    private func markGone(_ missing: Set<UUID>, route: Route) {
      guard var entry = restoring[route], let workspace else { return }
      func mark(_ space: Space) -> Space {
        var space = space
        var containers: [ContainerTab] = []
        for container in space.containers {
          let gone = container.terminals.filter { missing.contains($0.id) }
          guard !gone.isEmpty else { containers.append(container); continue }
          var kept = container
          for tab in gone { _ = kept.arrangement.detachTab(tab.id) }
          let whole = kept.arrangement.panes.isEmpty
          if !whole { containers.append(kept) }
          for tab in gone {
            var tab = tab
            tab.terminal = nil; tab.gone = true; tab.isConnecting = false
            // A window of its own, under a new id: the server may still have the old one (with panes closed here).
            // A window all of whose panes are gone keeps its name.
            let alone = whole && gone.count == 1
            containers.append(ContainerTab(id: System.uuid(), node: ContainerTab.goneNode,
                                           name: alone ? container.name : tab.label, renamed: container.renamed,
                                           arrangement: PaneArrangement(tab: tab)))
          }
        }
        space.containers = containers
        if containers.allSatisfy(\.gone) { space.node = nil }
        if !containers.contains(where: { $0.id == space.selectedContainer }) { space.selectedContainer = containers.first?.id }
        if let selected = space.selectedContainer { space.presentation?.reconcile(containers.map(\.id), near: selected) }
        return space
      }
      let ids = Set(entry.presentation.map(\.id))
      entry.presentation = entry.presentation.map(mark)
      restoring[route] = entry
      workspace.updateLayout { next in
        for index in next.spaces.indices where ids.contains(next.spaces[index].id) { next.spaces[index] = mark(next.spaces[index]) }
      }
      let name = workspace.hosts.record(hosts[route] ?? host).name
      for id in missing {
        TerminalRuntime.shared.chat.sessions[id]?.status = "This tab no longer exists on \(name). Its transcript is read-only."
      }
      diagnostic("Helper saved view keeps gone tabs: route=\(route), gone=\(missing.count)")
    }

    /// `close` for a node of a space still restoring (`route`'s saved view): the server is never asked. The whole space
    /// leaves for the detached list unless terminated; a window or tab leaves the saved view, which is then matched to the
    /// server's tree again. A route left with nothing to restore releases its server view.
    private func closeSaved(_ node: UInt64, in space: Space, route: Route, policy: Policy) {
      guard var entry = restoring[route], let workspace else { return }
      // The space's roots in this server's tree, by their keys: a closed space detaches there.
      let roots = space.node == node ? (trees[route]?.nodes ?? [:]).filter { $0.value.kind == .session && entry.nodes[$0.value.key] == space.id }.map(\.key) : []
      let tabs = space.node == node ? space.tabs.map(\.id) : space.tabs.filter { tab in
        tab.terminal == node || space.containers.contains { $0.node == node && $0.terminals.contains { $0.id == tab.id } }
      }.map(\.id)
      let released = space.tabs.filter { tabs.contains($0.id) }.flatMap(\.surfaceIDs)
      workspace.updateLayout { next in
        if space.node == node, let index = next.spaces.firstIndex(where: { $0.id == space.id }) {
          next.removeSpace(at: index)
        } else {
          for id in tabs { _ = next.detachTab(id) }
        }
      }
      let remaining = workspace.spaces.first { $0.id == space.id }
      entry.presentation = entry.presentation.compactMap { $0.id == space.id ? remaining : $0 }
      if remaining == nil, policy != .terminate {
        let detached = Detached(route: route, presentation: [space], nodes: entry.nodes)
        if let index = detachedRoutes.firstIndex(where: { $0.route == route }) {
          detachedRoutes[index].presentation.removeAll { $0.id == space.id }
          detachedRoutes[index].presentation.append(space)
          detachedRoutes[index].nodes.merge(detached.nodes) { _, latest in latest }
        } else {
          detachedRoutes.append(detached)
        }
      }
      workspace.onCloseTabs(released)
      for root in roots { perform { link in try await Mux.send(Api.Commands.MuxDetach.self, .init(node: try Mux.node(root), detached: true), route: link, epoch: self.epoch) } }
      guard entry.presentation.isEmpty else {
        restoring[route] = entry
        guard let tree = trees[route] else { return }
        do { try apply(tree, route: route) } catch { fail(error) }
        return
      }
      restoring.removeValue(forKey: route)
      subscribing.removeValue(forKey: route)?.task.cancel()
      if let object = observations.removeValue(forKey: route) { Mux.close(object, route: self.route) }
      restored(route)
    }

    /// Whether the node is a server's (tmux), whose busy work a close can detach, rather than the app's own.
    func serverNode(_ node: UInt64) -> Bool {
      trees.values.contains { tree in tree.nodes[node] != nil && external(tree.backend) }
    }

    /// Whether every pane of `node` sits at its shell with nothing running, as the helper's close check finds it
    /// (`mux.dismiss` with `check`, which closes nothing); nil when the helper cannot say.
    func idle(_ node: UInt64) async -> Bool? {
      guard !stopped, let id = try? Mux.node(node),
            let checked = try? await Mux.send(Api.Commands.MuxDismiss.self, .init(node: id, check: true), route: route, epoch: self.epoch) else { return nil }
      return !checked.confirmation
    }

    /// `deciding`: the user's Close of a server's tab (`AppDelegate.closeServerTab`). The tab goes at once, as any
    /// close's; then `deciding` picks the policy sent instead of `policy` (it checks, and asks while busy): Detach
    /// detaches it, nil (Cancel) shows it again and sends nothing.
    @discardableResult
    func close(_ node: UInt64, policy: Policy,
               preparing: (@MainActor () async throws -> Void)? = nil,
               deciding: (@MainActor () async -> Policy?)? = nil) -> Task<Void, Never> {
      close(node, policy: policy, preparing: preparing, deciding: deciding, gated: true)
    }

    /// `gated` false: the detach a deciding close turns into, which must not wait for that close itself.
    @discardableResult
    private func close(_ node: UInt64, policy: Policy,
                       preparing: (@MainActor () async throws -> Void)?,
                       deciding: (@MainActor () async -> Policy?)?, gated: Bool) -> Task<Void, Never> {
      if policy == .detach, let pending = dismissals[node] { return pending.task }
      // A space still restoring shows the view saved from an earlier connection: its node ids are that connection's, not
      // this helper's, until the restore has matched them to this server's tree. Closing any of it changes only the
      // saved view, as offline.
      if let space = owned.first(where: { space in
        space.node == node || space.containers.contains { $0.node == node } || space.tabs.contains { $0.terminal == node }
      }), let route = restoring.first(where: { $0.value.presentation.contains { $0.id == space.id } })?.key {
        closeSaved(node, in: space, route: route, policy: policy)
        return Task {}
      }
      let source = owned.first { space in
        space.node == node || space.containers.contains { $0.node == node } || space.tabs.contains { $0.terminal == node }
      }
      let route = source?.backend.flatMap { routes[$0] }
      if preparing != nil, let source { preparingCloses[node] = source }
      if let source, let route { hosts[route] = source.hostID }
      let waiting = route.flatMap { creations[$0] }.map { Array($0.values) } ?? []
      let spaces = owned.filter { $0.node == node }
      let entry = (spaces.isEmpty ? nil : route).map { route in
        Detached(route: route, presentation: spaces, nodes: Dictionary(uniqueKeysWithValues: identity.compactMap { key, id in // unique-keys: the entries of a dictionary (identity)
          guard key.route == route, case .node(let node) = key.entity else { return nil }
          return (node, id)
        }))
      }
      // Gone at once; a refused close shows it again from the server's next tree.
      closing.insert(node)
      let removed = Set(owned.filter { $0.node == node }.map(\.id))
      let terminals = owned.flatMap { space in
        space.tabs.filter { tab in
          tab.terminal == node || space.containers.contains { container in
            container.node == node && container.terminals.contains { $0.id == tab.id }
          }
        }.map(\.id)
      }
      // A terminal on its way out of what closes (a host move pulls it out of its window) goes with it once it landed.
      for terminal in owned.flatMap(\.tabs).filter({ terminals.contains($0.id) }).compactMap(\.terminal) {
        guard let move = relocating[terminal] else { continue }
        own(Task {
          await move.value
          guard !stopped, let tree = trees.values.first(where: { $0.nodes[terminal] != nil }), !tree.under(terminal, node) else { return }
          close(terminal, policy: policy)
        })
      }
      var seen = Set<UUID>()
      let released = (terminals + spaces.flatMap { $0.tabs.flatMap(\.surfaceIDs) }).filter { seen.insert($0).inserted }
      var dismissed = false
      let dismiss = { [self] in
        guard !dismissed else { return }
        dismissed = true
        let selected = workspace?.activeTab?.id
        workspace?.updateLayout { next in
          for s in next.spaces.indices.reversed() where removed.contains(next.spaces[s].id) { next.removeSpace(at: s) }
          for id in terminals { next.detachTab(id) }
        }
        if let workspace, workspace.activeTab?.id != selected, let tab = workspace.activeTab {
          workspace.selectTab(tab.id)
        }
        if policy == .detach, let entry {
          if let index = detachedRoutes.firstIndex(where: { $0.route == entry.route }) {
            let saved = Set(entry.presentation.map(\.id))
            detachedRoutes[index].presentation.removeAll { saved.contains($0.id) }
            detachedRoutes[index].presentation += entry.presentation
            detachedRoutes[index].nodes.merge(entry.nodes) { _, latest in latest }
          } else {
            detachedRoutes.append(entry)
          }
        }
        if policy == .detach { workspace?.onCloseTabs(released) }
      }
      // A remote detach keeps its views until the server confirms it: the link they live on may end with the last one.
      if policy != .detach || entry == nil || stopped || endpoint.connection == nil { dismiss() }
      var confirmed = false
      if stopped {
        preparingCloses.removeValue(forKey: node)
        if policy != .detach { workspace?.onCloseTabs(released) }
        return Task {}
      }
      // A deciding close does not wait for the ones before it (each decides on its own); a close turned into a detach
      // does not wait for the close it came from.
      let task = perform(gated: gated && deciding == nil) { link in
        defer { self.preparingCloses.removeValue(forKey: node) }
        for task in waiting { await task.value }
        guard !self.stopped, !Task.isCancelled else { return }
        let id = try Mux.node(node)
        // detach: mux.detach; terminate: mux.kill; prompt (ask when a program runs): mux.dismiss, which closes idle work,
        // detaches busy work on an independent server and asks (confirmation) before ending the helper's own.
        let result: (closed: Bool, confirmation: Bool)
        var requested = false
        do {
          if let preparing {
            try await preparing()
            guard !self.stopped, !Task.isCancelled else { return }
            self.preparingCloses.removeValue(forKey: node)
            if let route, let tree = self.trees[route], tree.nodes[node] == nil {
              self.closing.remove(node)
              self.workspace?.onCloseTabs(terminals)
              confirmed = true
              return
            }
          }
          var sent = policy
          if let deciding {
            guard let decided = await deciding() else {
              if !self.stopped, !Task.isCancelled { self.reveal(node) }
              return
            }
            guard !self.stopped, !Task.isCancelled else { return }
            if decided == .detach {
              self.close(node, policy: .detach, preparing: nil, deciding: nil, gated: false)
              return
            }
            sent = decided
          }
          requested = true
          switch sent {
          case .detach:
            try await Mux.send(Api.Commands.MuxDetach.self, .init(node: id, detached: true), route: link, epoch: self.epoch)
            result = (true, false)
          case .terminate:
            try await Mux.send(Api.Commands.MuxKill.self, .init(node: id), route: link, epoch: self.epoch)
            result = (true, false)
          case .prompt:
            let dismissed = try await Mux.send(Api.Commands.MuxDismiss.self, .init(node: id), route: link, epoch: self.epoch)
            result = (dismissed.closed, dismissed.confirmation)
          }
        } catch {
          self.preparingCloses.removeValue(forKey: node)
          // An ended control client answers Gone even while its last topology remains visible. The close has no
          // live target to refuse it: keep its presentation hidden and release the view, rather than resurrect it.
          if requested, policy != .detach, !self.stopped, !Task.isCancelled,
             (error as? HelperFailure)?.code == "expired" {
            self.workspace?.onCloseTabs(released)
            return
          }
          // Exit can remove the terminal before a checked quit reply settles. There is no tab to restore;
          // release the view held for preparation without treating the failed command as delivered.
          if preparing != nil, policy != .detach, !self.stopped, !Task.isCancelled,
             let route, let tree = self.trees[route], tree.nodes[node] == nil {
            self.closing.remove(node)
            self.workspace?.onCloseTabs(released)
            return
          }
          if !self.stopped, !Task.isCancelled, policy != .detach { self.reveal(node) }
          throw error
        }
        // A detach the server confirmed is done whatever this workspace does next: its link may end right after it (the
        // last view on it gone), and the space it took goes to the detached ones, to be restored from there.
        let detached = policy == .detach && result.closed
        guard detached || !self.stopped && !Task.isCancelled else { return }
        confirmed = result.closed
        if result.closed, policy != .detach { self.workspace?.onCloseTabs(terminals) }
        if !result.closed, !result.confirmation, policy != .detach { self.reveal(node) }
        // A detached node stays in the server's tree (marked detached): it is no longer closing.
        if policy == .detach { self.closing.remove(node) }
        if detached {
          if !self.stopped, !Task.isCancelled { await self.published() }
          dismiss()
        }
        // mux.dismiss detached busy work on an independent server already (the helper's, as old NativeTabClose did);
        // only the helper's own shells ask before ending their processes. The user's Close of a server's tab asks before
        // this (`AppDelegate.closeServerTab`), as the phone's does.
        if result.confirmation {
          // Named as the user's Close Tab names it, with what this Mac sees running on its tty.
          let tab = terminals.first.flatMap { id in self.workspace?.liveTab(id) }
          let programs = terminals.flatMap { TerminalRuntime.shared.views[$0]?.jobs ?? [] }
          if AppDelegate.confirmClose(.tab(tab?.label ?? "Terminal"), programs: programs, in: NSApp.mainWindow) {
            guard !self.stopped, !Task.isCancelled else { return }
            do { try await Mux.send(Api.Commands.MuxKill.self, .init(node: id), route: link, epoch: self.epoch) }
            catch {
              if !self.stopped, !Task.isCancelled { self.reveal(node) }
              throw error
            }
          } else if !self.stopped, !Task.isCancelled { self.reveal(node) }
        }
      }
      // A window a host move is taking out of the space that closes goes with it, whichever the server did first: moved
      // first, it landed in a space of its own that this close did not reach. One the user moved out stays.
      for (moved, from) in hostMoves where from == node {
        guard let move = placing[moved] else { continue }
        own(Task {
          await move.value
          await task.value
          guard !stopped, confirmed, let landed = owned.first(where: { $0.id == moved })?.node,
            trees.values.contains(where: { $0.nodes[landed] != nil }) else { return }
          close(landed, policy: policy)
        })
      }
      if policy == .detach {
        let dismissal = Task {
          await task.value
          self.dismissals.removeValue(forKey: node)
          guard !self.stopped, !Task.isCancelled else { return }
          if !confirmed {
            entry?.presentation.forEach { self.forget($0.id) }
            self.reveal(node)
          }
          if let route, let tree = self.trees[route] {
            do { try self.apply(tree, route: route) } catch { self.fail(error) }
          }
        }
        own(dismissal)
        dismissals[node] = (route, dismissal)
        return dismissal
      }
      if deciding != nil {
        let id = System.uuid()
        decidingCloses[id] = task
        Task { await task.value; self.decidingCloses[id] = nil }
      }
      return task
    }

    /// A multiplexer's own command on `node`'s server, as its control client there (a tmux prefix binding's, mux.command):
    /// the tree it changes comes as any other; a refusal (a command that can't run, a native space) shows as the
    /// helper's error.
    func command(_ node: UInt64, _ text: String) {
      // What the helper would refuse as a mux command is refused here, in the user's words, and never sent.
      guard PrefixTable.sendable(text) else {
        fail(HelperFailure(code: "unsupported", message: "“\(text)” is a tmux command Dispatch can't run."))
        return
      }
      let route = trees.first { $0.value.nodes[node] != nil }?.key
      if let route { commanding[route, default: 0] += 1 }
      perform { link in
        defer { if let route { self.commanding[route, default: 1] -= 1 } }
        try await Mux.send(Api.Commands.MuxCommand.self, .init(node: try Mux.node(node), text: text), route: link, epoch: self.epoch)
        await self.published()
        if let route, let tree = self.trees[route] { try self.apply(tree, route: route) }
      }
    }

    /// nil before a session answered; `.some(nil)` when it has no prefix Dispatch can see.
    func prefixTable(session node: UInt64) -> PrefixTable?? {
      prefixReads.values.lazy.compactMap { $0[node]?.table }.first
    }

    /// One read per session at a time; a read asked for meanwhile follows it. A failed read keeps the last table
    /// without showing an error. The read number rejects answers after the session leaves or its route reopens.
    func readPrefixTable(session node: UInt64) {
      guard !stopped, let backendRoute = prefixReads.first(where: { $0.value[node] != nil })?.key else { return }
      guard prefixReads[backendRoute]?[node]?.reading == nil else {
        prefixReads[backendRoute]?[node]?.again = true
        return
      }
      prefixRead += 1
      let read = prefixRead
      prefixReads[backendRoute]?[node]?.reading = read
      operations += 1
      let task = Task {
        defer { operations -= 1 }
        await shutdown?.value
        let server: Api.MuxPrefixTable?
        if !stopped, !Task.isCancelled {
          server = try? await Mux.send(Api.Commands.MuxPrefix.self, .init(node: try Mux.node(node)), route: self.route, epoch: self.epoch)
        } else { server = nil }
        guard prefixReads[backendRoute]?[node]?.reading == read else { return }
        prefixReads[backendRoute]?[node]?.reading = nil
        if let server {
          prefixReads[backendRoute]?[node]?.table = .some(PrefixTable.tmux(server: server))
          prefixReads[backendRoute]?[node]?.failures = 0
        } else {
          prefixReads[backendRoute]?[node]?.failures += 1
        }
        if prefixReads[backendRoute]?[node]?.again == true {
          prefixReads[backendRoute]?[node]?.again = false
          readPrefixTable(session: node)
        }
      }
      own(task)
    }

    /// A prefix binding's window index (`select-window -t :=N`) on the server of `node`: an index the session has no
    /// window at is refused with a beep, as tmux only shows a message for it, never an error.
    func selectWindow(_ node: UInt64, index: Int) {
      let route = trees.first { $0.value.nodes[node] != nil }?.key
      if let route { commanding[route, default: 0] += 1 }
      perform { link in
        defer { if let route { self.commanding[route, default: 1] -= 1 } }
        do {
          try await Mux.send(Api.Commands.MuxCommand.self, .init(node: try Mux.node(node), text: "select-window -t :=\(index)"), route: link, epoch: self.epoch)
        } catch let failure as HelperFailure where failure.message.hasPrefix("can't find window") {
          NSSound.beep()
          return
        }
        await self.published()
        if let route, let tree = self.trees[route] { try self.apply(tree, route: route) }
      }
    }

    /// Shown at once; a failed rename shows the server's name again from its latest tree.
    func rename(_ id: UUID, name: String) {
      guard let space = owned.first(where: { $0.id == id || $0.containers.contains { $0.id == id } || $0.tabs.contains { $0.id == id } })
      else { return }
      let node = Self.target(id, in: owned)
      // Offline only what the server never confirmed takes a name; it goes out once a tree shows it.
      guard node == nil || !offline(space) else { return }
      renaming[id] = (name, node, false)
      workspace?.updateLayout { next in Self.name(id, name, in: &next.spaces) }
      guard let node else { return }
      perform { route in
        do { try await Mux.send(Api.Commands.MuxRename.self, .init(node: try Mux.node(node), name: name), route: route, epoch: self.epoch) } catch {
          if self.renaming[id]?.name == name {
            self.renaming[id]?.failed = true
            self.reapply(node)
          }
          throw error
        }
      }
    }

    private static func target(_ id: UUID, in spaces: [Space]) -> UInt64? {
      for space in spaces {
        if space.id == id { return space.node }
        for container in space.containers {
          if container.id == id { return container.node == 0 ? nil : container.node }
        }
        if let tab = space.tabs.first(where: { $0.id == id }) { return tab.terminal }
      }
      return nil
    }

    private static func name(_ id: UUID, _ name: String, in spaces: inout [Space]) {
      for s in spaces.indices {
        if spaces[s].id == id { spaces[s].name = name }
        for c in spaces[s].containers.indices where spaces[s].containers[c].id == id {
          spaces[s].containers[c].name = name
          spaces[s].containers[c].renamed = true
        }
        for p in spaces[s].panes.indices {
          for t in spaces[s].panes[p].tabs.indices where spaces[s].panes[p].tabs[t].id == id {
            spaces[s].panes[p].tabs[t].customTitle = name.isEmpty ? nil : name
          }
        }
      }
    }

    /// A close that didn't happen: the latest tree shows the node again with its identities.
    private func reveal(_ node: UInt64) {
      closing.remove(node)
      reapply(node)
    }

    /// The latest tree that has `node`, shown again (a refused change needs no new publication).
    private func reapply(_ node: UInt64) {
      for (route, tree) in trees where tree.nodes[node] != nil {
        do { try apply(tree, route: route) } catch { fail(error) }
      }
    }

    func cancelRestores() {
      restoration = System.uuid()
      for task in tasks.values where task.retaining { task.cancel() }
    }

    @discardableResult
    func stop(retaining: Bool = false) -> Task<Void, Never> {
      for node in Array(preparingCloses.keys) { reveal(node) }
      preparingCloses.removeAll()
      if !retaining { cancelRestores() }
      if retaining, errorIsDisconnect { dismissError() }
      if stopped {
        let owned = tasks.values.filter { !retaining || !$0.retaining }
        for task in owned { task.cancel() }
        let previous = stopping
        let task = Task {
          await previous?.value
          for task in owned { await task.wait() }
          await drain(retaining: retaining)
        }
        stopping = task
        return task
      }
      stopped = true
      // Closed once stopped, unless a workspace on the same route took them over (`handed`, init's `previous`).
      handed = carriers
      // Only an explicit Disconnect ends them with their route; a lost one keeps them for the reconnect.
      let explicit = endpoint.connection.map(TerminalRuntime.shared.ssh.disconnectedOnPurpose) == true
      let carriedTabs = explicit ? carriers.values.values.map(\.id) : []
      let carried = carriers.end()
      // An unconfirmed creation has no native terminal to retain across transport loss.
      let unconfirmed = owned.flatMap { space in
        (pendingSpaces.contains(space.id) ? space.tabs : space.containers
          .filter { placeholders.contains($0.id) }.flatMap(\.terminals))
          .filter { $0.terminal == nil }.map(\.id)
      }
      workspace?.updateLayout { next in
        for tab in unconfirmed { next.detachTab(tab) }
      }
      placeholders.formIntersection(owned.flatMap(\.containers).map(\.id))
      pendingSpaces.formIntersection(owned.map(\.id))
      placing.values.forEach { $0.cancel() }
      confirming.removeAll()
      catalog.cancel()
      opening.values.forEach { $0.cancel() }
      subscribing.values.forEach { $0.task.cancel() }
      subscribing.removeAll()
      pending.values.forEach { $0.cancel() }
      restoreRequests.values.forEach { $0.task.cancel() }
      restoreRequests.removeAll()
      restoreRequestsChanged()
      restoreTails.removeAll()
      // A queued restore may still be awaiting final detach when its transport retires: kept for authenticated recovery.
      if !retaining { restoreSpaces.removeAll() }
      restoringWindows.removeAll()
      for route in Array(roots.keys) { rooted(route, .failure(CancellationError())) }
      activating.removeAll()
      selections.removeAll()
      for object in observations.values { Mux.close(object, route: route) }
      observations.removeAll()
      if let tab = watching?.tab { unobserve(tab) }
      if let listing { Mux.close(listing, route: route) }
      listing = nil
      let owned = tasks.values.filter { !retaining || !$0.retaining }
      for task in owned { task.cancel() }
      let task = Task {
        for task in owned { await task.wait() }
        await drain(retaining: retaining)
        workspace?.onCloseTabs(carried)
        // A carried login ends with the route it carried (0.1.9 retires a handoff's launcher): unless a workspace on the
        // same route took it over, its pane here never comes back as a local space.
        if let workspace {
          for tab in carriedTabs where !workspace.helpers.values.contains(where: { $0 !== self && $0.retains(tab) }) {
            workspace.endedCarriers.insert(tab)
          }
        }
      }
      stopping = task
      return task
    }

    /// Keep a task until it finishes, even if its route or tab leaves the current workspace state.
    private func own<T: Sendable, E: Error>(_ task: Task<T, E>, retaining: Bool = false) {
      let id = nextTask
      nextTask += 1
      tasks[id] = (retaining: retaining, cancel: { task.cancel() }, wait: { _ = await task.result; self.tasks.removeValue(forKey: id) })
      Task {
        _ = await task.result
        tasks.removeValue(forKey: id)
      }
    }

    func drain(retaining: Bool = false, cancelling: Bool = true) async {
      for _ in 0... {
        let owned = tasks.values.filter { !retaining || !$0.retaining }
        guard !owned.isEmpty else { break }
        if cancelling { for task in owned { task.cancel() } }
        for task in owned { await task.wait() }
      }
    }

    /// Lets trees queued before a command's answer apply first (they went out before it).
    private func published() async {
      await withCheckedContinuation { continuation in
        DispatchQueue.main.async { continuation.resume() }
      }
    }

    /// One of this workspace's operations on its route: counted while it runs (what waits for the workspace to settle
    /// waits for it), its failure shown.
    /// The user's server-tab closes still deciding (`close` `deciding`: a check, maybe a question). Operations made
    /// after one wait until it has gone out and been answered, so the server sees them in the order made: a move sent
    /// first would count the closing tab in its index.
    @ObservationIgnored private var decidingCloses: [UUID: Task<Void, Never>] = [:]

    @discardableResult
    private func perform(moving: Bool = false, gated: Bool = true,
                         _ operation: @escaping @MainActor (UInt64) async throws -> Void) -> Task<Void, Never> {
      operations += 1
      if moving { moves += 1 }
      let earlier = gated ? Array(decidingCloses.values) : []
      let task = Task {
        defer { operations -= 1 }
        for close in earlier { await close.value }
        do {
          guard !stopped else { throw CancellationError() }
          await shutdown?.value
          try Task.checkCancellation()
          try await operation(route)
        } catch { if !stopped && !Task.isCancelled { fail(error) } }
        // Answered, done or refused: the tree showing it went out before the answer, and applies on this turn.
        if moving {
          await published()
          moves -= 1
        }
      }
      own(task)
      return task
    }

    func dismissError() { error = nil; errorIsDisconnect = false; errorIsNotice = false }

    /// Shows `message` where errors show; a restore waiting on this workspace goes on. An error shown already stays.
    private func tell(_ message: String) {
      guard error == nil || errorIsNotice else { return }
      error = message
      errorIsDisconnect = false
      errorIsNotice = true
    }

    func fail(_ failure: any Error) {
      // A target that ended meanwhile (a session that exited, a closed window) is shown by the tree; its refused
      // operation is not an error.
      guard !(failure is CancellationError), (failure as? HelperFailure)?.code != "expired" else { return }
      let disconnect = (failure as? LinkError) == .lost
      guard !disconnect || !stopped else { return }
      error = failure.localizedDescription
      errorIsDisconnect = disconnect
      errorIsNotice = false
      inherited = false
    }

    /// Tabs without a host of their own take their backend's origin or authenticated endpoint.
    func inherit(_ backend: UInt64) {
      guard let workspace else { return }
      if let context = sources(backend).compactMap({ workspace.hosts.terminals[$0] }).first {
        origins[backend] = context
      }
      if origins[backend] == nil, let connection = endpoint.connection, host != .local, !host.isProvisional {
        origins[backend] = .init(host: host, generation: connection.rawValue, state: .connected, authenticated: true)
      }
      guard let context = origins[backend] else { return }
      for surface in owned.filter({ $0.backend == backend }).flatMap(\.tabs).flatMap(\.surfaceIDs)
      where workspace.hosts.terminals[surface] == nil {
        workspace.hosts.associate(surface, context: context)
      }
    }

    /// An id the app gave a node, as the mux commands take it (u16: every id a tree names is one).
    /// A tab for a pane the tree shows, keeping what the app already had for it.
    private func tab(_ pane: Api.MuxPane, route: Route, prior: [UUID: TerminalTab], default directory: String,
                     window: String? = nil) -> TerminalTab {
      let key = Key(route: route, entity: .node(pane.target ?? "#\(pane.id)"))
      let terminal = UInt64(pane.id)
      let identifier = assigned[terminal] ?? id(key)
      identity[key] = identifier
      let cwd = pane.cwd
      var tab = prior[identifier] ?? TerminalTab(id: identifier, directory: cwd ?? directory)
      tab.title = pane.title
      tab.agent = Self.agentName(pane, window: window)
      tab.directory = serverDirectory(tab, cwd)
      tab.terminal = terminal
      // A pending tab this terminal fills (its creation's placeholder) is connected now.
      tab.isConnecting = TerminalRuntime.shared.hosts.reconnect.awaitingRestore(tab.id)
      return tab
    }

    private func apply(_ tree: Tree, route: Route) throws {
      // A detached view remains visible until its server confirmed the detach: publish the dismissal atomically.
      guard !dismissals.values.contains(where: { $0.route == route }) else { return }
      guard let workspace, admitted(route, finishing: tree.tree) else { return }
      if restoring[route] == nil, creating[route, default: 0] == 0, !stopped,
        epoch == AppHelper.objects.epoch, workspace.helpers[endpoint] === self, UInt16(route.key) == nil
      {
        let roots = Set(tree.tree.sessions.filter { !$0.detached }.compactMap(\.target))
        var presentation: [Space] = []
        var names: [String: UUID] = [:]
        for helper in workspace.helpers.values where helper !== self && helper.host == host {
          for entry in helper.detachedRoutes where entry.route == route {
            let matched = Set(roots.compactMap { entry.nodes[$0] })
            let saved = entry.presentation.filter { matched.contains($0.id) && !helper.isRestoring($0.id) }
            guard !saved.isEmpty else { continue }
            presentation += saved
            try names.merge(entry.nodes) { current, next in
              guard current == next else { throw ShownFailure("The retained terminal identity is ambiguous.") }
              return current
            }
          }
        }
        if !presentation.isEmpty {
          for (key, value) in names { identity[Key(route: route, entity: .node(key))] = value }
          restoring[route] = Detached(route: route, presentation: presentation, nodes: names)
        }
      }
      let selected = workspace.selectedSpace
      let previous = owned + (restoring[route]?.presentation ?? [])
      if let space = previous.first(where: { $0.backend == tree.backend }) { hosts[route] = space.hostID }
      routes[tree.backend] = route
      if multiplexer(of: tree.backend) == "tmux" {
        let sessions = tree.order.filter { $0.kind == .session && !$0.detached }.map(\.id)
        var reads = (prefixReads[route] ?? [:]).filter { sessions.contains($0.key) }
        for session in sessions where reads[session] == nil { reads[session] = PrefixRead() }
        prefixReads[route] = reads
        for session in sessions {
          guard let read = reads[session], read.table == nil, read.reading == nil, read.failures < 3 else { continue }
          readPrefixTable(session: session)
        }
      }
      let nodes = tree.nodes
      let physical = tree.tree.sessions.flatMap(\.windows).flatMap(\.panes)
      let panes = physical.filter { !$0.hidden }
      let tabs = previous.filter { $0.backend == tree.backend }.flatMap(\.tabs)
      let carried = Array(carriers.values.values)
      let released = carriers.update(epoch: AppHelper.objects.epoch, backend: tree.backend,
        panes: physical.map { (UInt64($0.id), $0.hidden) },
        tabs: Dictionary(tabs.compactMap { tab in tab.terminal.map { ($0, tab) } }, uniquingKeysWith: { first, _ in first }))
      defer { workspace.onCloseTabs(released) }

      if var restored = restoring[route] {
        let requested = Set(restored.presentation.flatMap(\.tabs).filter { $0.terminal != nil }.map(\.id))
        let available = Set(panes.compactMap { restored.nodes[$0.target ?? "#\($0.id)"] })
        if !requested.isSubset(of: available) {
          // What the server still has comes back; tabs whose terminals are gone stay, read-only (`markGone`).
          markGone(requested.subtracting(available), route: route)
          try apply(tree, route: route)
          return
        }
        matchRestoredGroups(tree, entry: &restored)
        restoring[route] = restored
        let roots = Set(restored.presentation.map(\.id))
        // Closing a retained pane while offline changes only its presentation, never the server.
        for pane in panes {
          let terminal = UInt64(pane.id)
          guard let id = restored.nodes[pane.target ?? "#\(pane.id)"], !requested.contains(id),
            sequence(first: terminal, next: { nodes[$0]?.parent }).prefix(nodes.count + 2).contains(where: {
              nodes[$0].flatMap { restored.nodes[$0.key] }.map(roots.contains) == true
            }) else { continue }
          closing.insert(terminal)
        }
        // Offline moves become native operations only after this server generation and every retained terminal have
        // been verified against the new tree.
        for space in restored.presentation where pendingSpaces.contains(space.id) && placing[space.id] == nil {
          guard let window = space.containers.first,
            let node = nodes.first(where: { $0.value.kind == .window && restored.nodes[$0.value.key] == window.id }),
            let parent = node.value.parent else { continue }
          for pane in panes where tree.under(UInt64(pane.id), node.key) {
            adoptedSpaces[UInt64(pane.id)] = space.id
            movedFrom[UInt64(pane.id)] = parent
          }
          placing[space.id] = perform { link in
            defer { self.placing.removeValue(forKey: space.id) }
            try await self.place(node.key, .workspace(space.name), route: link)
            await self.published()
          }
        }
      }
      let hidden = tree.tree.detached.map { window in
        DetachedWindow(id: id(Key(route: route, entity: .node(window.target ?? "#\(window.id)"))), node: UInt64(window.id), parent: nil,
                       name: window.name, route: route, host: hosts[route] ?? host)
      } + tree.tree.sessions.flatMap { session in
        session.windows.filter(\.detached).map { window in
          DetachedWindow(id: id(Key(route: route, entity: .node(window.target ?? "#\(window.id)"))), node: UInt64(window.id),
                         parent: UInt64(session.id), name: window.name, route: route, host: hosts[route] ?? host)
        }
      }
      detachedWindows = detachedWindows.filter { $0.route != route } + hidden.filter { !forgottenWindows.contains($0.id) }
      // A tab leaves only when the helper showed its terminal before and no longer does: a tab can hold a terminal newer
      // than this tree (the create reply and the notification race), and tabs whose terminal is not created yet have none.
      let current = Set(panes.map { UInt64($0.id) })
      let ended = previous.filter { $0.backend == tree.backend }.flatMap(\.tabs).filter {
        $0.terminal.map { seen.contains($0) && !current.contains($0) } == true
      }
      // A restored login can fail before its background tab ever mounts a renderer. Its helper's tree still
      // owns the process end: keep the saved tab and retry control just as TerminalView.didExit does.
      let retries = Set(ended.filter { TerminalRuntime.shared.hosts.reconnect.restoredShellExited($0.id) }.map(\.id))
      let gone = { [seen] (tab: TerminalTab) in
        !retries.contains(tab.id) && tab.terminal.map { seen.contains($0) && !current.contains($0) } == true
      }
      // A move racing a detach can finish with no destination terminal at all.
      for space in previous where space.backend == tree.backend && pendingSpaces.contains(space.id)
        && !space.tabs.isEmpty && space.tabs.allSatisfy(gone) {
        pendingSpaces.remove(space.id)
        adoptedSpaces = adoptedSpaces.filter { $0.value != space.id }
        movedFrom = movedFrom.filter { adoptedSpaces[$0.key] != nil }
      }
      defer { seen.formUnion(current) }
      var spaces: [Space] = []
      // Indexed once: a large server has hundreds of windows, and a scan per window is quadratic.
      let priorTabs = Dictionary((previous.flatMap(\.tabs) + carried).map { ($0.id, $0) }) { first, _ in first }
      let priorContainers = Dictionary(previous.flatMap(\.containers).map { ($0.id, $0) }) { first, _ in first }
      for session in tree.tree.sessions where !session.detached {
        let root = UInt64(session.id), rootKey = session.target ?? "#\(session.id)"
        // Another connection's space shows it (`yields`).
        if yielded[route]?.contains(rootKey) == true { continue }
        // A space shown while its creation was pending keeps its id: selection and drafts stay with it.
        if let created = panes.first(where: {
          adoptedSpaces[UInt64($0.id)].map { !confirming.contains($0) } == true
            && tree.under(UInt64($0.id), root) && movedFrom[UInt64($0.id)] != root
        }), let placeholder = adoptedSpaces.removeValue(forKey: UInt64(created.id)) {
          // A moved window can get a new native key; keep its app identity with its terminals.
          if let window = previous.first(where: { $0.id == placeholder })?.containers.first(where: {
            $0.terminals.contains { $0.terminal == UInt64(created.id) }
          }) {
            adopted[UInt64(created.id)] = window.id
          }
          for (terminal, space) in adoptedSpaces where space == placeholder { adoptedSpaces.removeValue(forKey: terminal) }
          movedFrom = movedFrom.filter { adoptedSpaces[$0.key] != nil }
          identity[Key(route: route, entity: .node(rootKey))] = placeholder
          pendingSpaces.remove(placeholder)
        }
        let identifier = id(Key(route: route, entity: .node(rootKey)))
        if restoring[route]?.presentation.contains(where: { $0.id == identifier }) != true,
          detachedRoutes.first(where: { $0.route == route })?.presentation.contains(where: { $0.id == identifier }) == true
        {
          continue
        }
        let windows = session.windows.filter { !$0.detached }
        // Every window of this space is detached: the space leaves until one is restored.
        if windows.isEmpty, !session.windows.isEmpty { continue }
        // A collapsed window's panes sit in the session itself (a native backend's tabs): each its own tab where the user
        // put it, a new one its own space.
        if windows.allSatisfy(\.collapsed) {
          let values = windows.flatMap(\.panes).filter { !$0.hidden && !closing.contains(UInt64($0.id)) }.map {
            tab($0, route: route, prior: priorTabs, default: workspace.defaultDirectory)
          }
          // A login another helper carries for its route (`Carriers`) stays hidden: its pane here
          // runs no client any more, which does not make it this space's tab again.
          .filter { tab in !workspace.endedCarriers.contains(tab.id) && !workspace.helpers.values.contains { $0 !== self && $0.retains(tab.id) } }
          let removed = owned.filter { $0.backend == tree.backend }.flatMap(\.tabs).filter(gone).map(\.id)
          workspace.updateLayout { next in
            for id in removed { next.detachTab(id) }
            for tab in values {
              if let (s, p, t) = next.location(ofTab: tab.id) {
                next.spaces[s].panes[p].tabs[t] = tab
                next.spaces[s].backend = tree.backend
                next.spaces[s].node = root
              } else {
                var space = Space(name: Workspace.nextSpaceName(in: next.spaces), tab: tab, usesDirectoryName: true)
                space.backend = tree.backend
                space.node = root
                space.remote = endpoint.connection
                space.hostID = hosts[route] ?? host
                next.spaces.append(space)
                if next.selectedSpace == nil { next.selectedSpace = space.id }
              }
            }
          }
          workspace.onCloseTabs(removed)
          continue
        }
        var tabs: [ContainerTab] = []
        for window in windows {
          let shown = window.panes.filter { !$0.hidden }
          guard !shown.isEmpty else { continue }
          let values = shown.map { tab($0, route: route, prior: priorTabs, default: workspace.defaultDirectory, window: window.name) }
          let key = Key(route: route, entity: .node(window.target ?? "#\(window.id)"))
          var arrangement = PaneArrangement(tab: values[0])
          laying: if let layout = window.layout {
            var fractions: [UUID: CGFloat] = [:]
            let full = try self.layout(layout, window: window.id, route: route, tree: tree, fractions: &fractions)
            let visible = try self.layout(window.visible ?? layout, window: window.id, route: route, tree: tree, fractions: &fractions)
            // Tab ids are unique in a valid tree (`Mux.Tree.valid`: node keys appear once).
            let byID = Dictionary(values.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            let laid = full.paneIDs.compactMap { pane in byID[pane].map { Pane(id: pane, tabs: [$0]) } }
            // A layout naming none of the shown panes arranges nothing: the window shows its first pane alone.
            guard !laid.isEmpty else { break laying }
            arrangement.panes = laid
            arrangement.layout = visible
            arrangement.focusedPane = window.active.flatMap { active in tree.panes[UInt64(active)] }.map {
              id(Key(route: route, entity: .node($0.target ?? "#\($0.id)")))
            } ?? visible.paneIDs[0]
            // Existing-pane focus stays local. A newly created pane takes focus unless this app has an explicit inner-pane
            // selection in flight; container selection must not pin the old pane when that container gains a split.
            if commanding[route, default: 0] == 0,
              let prior = (priorContainers.isEmpty ? nil : priorContainers[id(key)])?.arrangement,
              let kept = prior.panes.first(where: { $0.id == prior.focusedPane }),
              prior.panes.contains(where: { $0.id == arrangement.focusedPane })
                || kept.activeTab?.terminal.map({ focusTargets[$0, default: 0] > 0 }) == true,
              arrangement.panes.contains(where: { $0.id == kept.id })
            {
              arrangement.focusedPane = kept.id
            }
            arrangement.splitFractions = fractions
            arrangement.preset = nil
            if full == visible, fractions.values.allSatisfy({ abs($0 - 0.5) < 0.015 }) {
              switch full {
              case .pane: arrangement.preset = .single
              case .split(_, .columns, .pane, .pane): arrangement.preset = .columns
              case .split(_, .rows, .pane, .pane): arrangement.preset = .rows
              case .split(_, .rows, .split(_, .columns, .pane, .pane), .pane): arrangement.preset = .twoAbove
              case .split(_, .rows, .split(_, .columns, .pane, .pane), .split(_, .columns, .pane, .pane)): arrangement.preset = .grid
              default: break
              }
            }
          } else {
            let saved = priorContainers[id(key)]?.arrangement
            arrangement = saved ?? arrangement
            let live = Set(values.map(\.id))
            for index in arrangement.panes.indices {
              arrangement.panes[index].tabs = arrangement.panes[index].tabs.compactMap { old in values.first { $0.id == old.id } }
              if !live.contains(arrangement.panes[index].selected), let tab = arrangement.panes[index].tabs.first {
                arrangement.panes[index].selected = tab.id
              }
            }
            let known = Set(arrangement.panes.flatMap { $0.tabs.map(\.id) })
            arrangement.panes[0].tabs += values.filter { !known.contains($0.id) }
          }
          // A moved window that got a new key takes the id it had; one still under the key that
          // names it (a tree from before the move) leaves the adoption waiting.
          if let pane = shown.first(where: { self.adopted[UInt64($0.id)].map { $0 != identity[key] } == true }),
            let kept = self.adopted.removeValue(forKey: UInt64(pane.id)) {
            identity[key] = kept
            placeholders.remove(kept)
          }
          tabs.append(ContainerTab(id: id(key), node: UInt64(window.id), name: window.name, renamed: window.renamed,
                                   arrangement: arrangement))
        }
        // Pending windows keep their presentation groups even when a tree predates their creation; gone tabs'
        // windows (`markGone`) keep their place after the server's.
        let kept = Set(tabs.map(\.id))
        tabs += (previous.first { $0.id == identifier }?.containers ?? [])
          .filter { (placeholders.contains($0.id) || $0.gone) && !kept.contains($0.id) }
        guard let first = tabs.first?.terminals.first else { continue }
        let known = previous.first { $0.id == identifier }
        var space = known ?? Space(name: session.name, tab: first)
        // Muted in an earlier launch, or before it was detached.
        if known == nil, endpoint == .local, let key = sessionKey(session, backend: tree.backend, route: route) {
          space.muted = workspace.mutedSessions.contains(key)
        }
        space.id = identifier
        space.name = session.name
        space.backend = tree.backend
        space.node = root
        space.remote = endpoint.connection
        space.containers = tabs
        // A space whose every terminal runs an SSH login shows under that host (a host move).
        space.hostID = workspace.loggedHost(space) ?? hosts[route] ?? host
        let focused = tabs.first { tab in tree.focus.map { tree.under($0, tab.node) } == true }?.id
        // A reattached space shows the server's selection (it may have moved while detached).
        let reattached = restoring[route]?.presentation.contains { $0.id == identifier } == true
          && !workspace.spaces.contains(where: { shown in
            shown.id == identifier && tabs.contains(where: { window in
              window.id == shown.selectedContainer && window.terminals.contains(where: { $0.id == shown.activeTab?.id })
            })
          })
        space.selectedContainer = (reattached ? focused : nil)
          ?? space.selectedContainer.flatMap { selected in tabs.contains { $0.id == selected } ? selected : nil } ?? focused ?? first.id
        if space.presentation == nil {
          space.presentation = TabPresentation(windows: tabs.map(\.id), selected: space.selectedContainer!, preset: .single)
        } else {
          space.presentation?.reconcile(tabs.map(\.id), near: space.selectedContainer)
          if reattached, let selected = space.selectedContainer { space.presentation?.select(selected) }
        }
        spaces.append(space)
      }
      // A space with nothing left on the server but gone tabs (`markGone`) stays as it is.
      // A saved one still names the last connection's backend: it is this route's by its saved view.
      let saved = Set(restoring[route]?.presentation.map(\.id) ?? [])
      for space in previous where (space.backend == tree.backend || saved.contains(space.id)) && space.node == nil
        && !space.containers.isEmpty && space.containers.allSatisfy(\.gone) && !spaces.contains(where: { $0.id == space.id }) {
        var space = space
        space.backend = tree.backend
        space.remote = endpoint.connection
        spaces.append(space)
      }
      // Pending placements stay in their optimistic space, including across an older move's confirmation.
      for index in spaces.indices {
        guard let node = spaces[index].node else { continue }
        spaces[index].containers.removeAll { $0.terminals.contains { tab in
          guard let terminal = tab.terminal else { return false }
          return self.movedFrom[terminal] == node || self.adoptedSpaces[terminal].map { self.confirming.contains($0) } == true
        } }
      }
      // Closing nodes stay hidden while the tree still has them; pending names show until confirmed.
      unseen.subtract(nodes.keys)
      // A dismissed creation's window arrived: detach it (it stays hidden until the server reports it detached).
      for terminal in detaching {
        guard let window = nodes[terminal]?.parent, nodes[window]?.kind == .window else { continue }
        detaching.remove(terminal)
        closing.remove(terminal)
        close(window, policy: .detach)
      }
      closing = closing.filter { node in unseen.contains(node) || trees.values.contains { $0.nodes[node] != nil } }
      spaces.removeAll { $0.node.map(closing.contains) == true }
      for index in spaces.indices {
        spaces[index].containers.removeAll { closing.contains($0.node) || $0.terminals.allSatisfy { $0.terminal.map(closing.contains) == true } }
      }
      spaces.removeAll { $0.containers.isEmpty }
      var visible = WorkspaceLayout(spaces: spaces, selectedSpace: nil)
      for tab in spaces.flatMap(\.tabs) where tab.terminal.map(closing.contains) == true { visible.detachTab(tab.id) }
      spaces = visible.spaces
      for (id, pending) in renaming {
        let node = Self.target(id, in: spaces)
        if let shown = node.flatMap({ nodes[$0] }), pending.failed || shown.name == pending.name {
          renaming.removeValue(forKey: id)
        } else {
          Self.name(id, pending.name, in: &spaces)
        }
      }
      // A transiently empty tree keeps what is shown; detached or closing windows really leave.
      if tree.tree.sessions.contains(where: { !$0.detached }), spaces.isEmpty, hidden.isEmpty, closing.isEmpty,
        !tree.tree.sessions.flatMap(\.windows).allSatisfy(\.collapsed) { return }
      // A partial restore can show one tab under both its saved and its new space. Leave the saved
      // layout in place for the next tree or a retry until the whole route can be published together.
      let identities = Set(spaces.map(\.id))
      unmatched[route] = saved.isSubset(of: identities) ? nil : saved.subtracting(identities)
      guard unmatched[route] == nil else { return }
      let old = owned.filter { $0.backend == tree.backend }
      let removed = old.flatMap(\.tabs).filter(gone).map(\.id)
      if !spaces.isEmpty || !old.filter(\.structured).isEmpty {
        workspace.updateLayout { next in
          // The tree's spaces replace those it showed before and any space with the same identity.
          let shown = { (space: Space) in
            identities.contains(space.id)
              || !space.containers.isEmpty && !self.pendingSpaces.contains(space.id) && space.backend == tree.backend && space.remote == self.endpoint.connection
          }
          // Shown spaces keep the user's order (other spaces may sit between them); new ones follow the last.
          let incoming = Dictionary(spaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
          var result: [Space] = []
          for space in next.spaces {
            if !shown(space) { result.append(space) } else if let latest = incoming[space.id] { result.append(latest) }
          }
          let placed = Set(result.map(\.id))
          let at = result.lastIndex(where: { identities.contains($0.id) }).map { $0 + 1 } ?? result.endIndex
          result.insert(contentsOf: spaces.filter { !placed.contains($0.id) }, at: at)
          next.spaces = result
          if !next.spaces.contains(where: { $0.id == next.selectedSpace }) {
            next.selectedSpace = spaces.first?.id ?? next.spaces.first?.id
          }
        }
      }
      workspace.onCloseTabs(removed)
      // A local multiplexer's spaces come back from their server after a relaunch: their saved views with them.
      if restoring[route] == nil, !TerminalRuntime.shared.files.launchedViews.isEmpty {
        TerminalRuntime.shared.files.restoreViews(present: Set(spaces.flatMap(\.tabs).map(\.id)))
      }
      for (id, pending) in renaming where pending.node == nil {
        if Self.target(id, in: owned) != nil { rename(id, name: pending.name) }
      }
      if focusing[route, default: 0] > 0, let focus = tree.focus { focusSeen[route, default: []].insert(focus) }
      // Another client's focus change selects its space, unless this app's own focus commands are in flight or the app
      // shows another server's or a local view.
      if let focus = tree.focus, let earlier = lastFocus[route], focus != earlier, focusing[route, default: 0] == 0,
        let selected = workspace.selectedSpace, spaces.contains(where: { $0.id == selected }),
        let target = spaces.first(where: { space in space.node.map { tree.under(focus, $0) } == true }),
        let container = target.containers.first(where: { tree.under(focus, $0.node) })
      {
        workspace.updateLayout { next in
          next.selectedSpace = target.id
          if let index = next.spaces.firstIndex(where: { $0.id == target.id }) {
            next.spaces[index].selectedContainer = container.id
            next.spaces[index].presentation?.select(container.id)
          }
          if let terminal = container.terminals.first(where: { $0.terminal == focus }) { next.selectTab(terminal.id) }
        }
      }
      if let focus = tree.focus { lastFocus[route] = focus }
      var restoredSpace: UUID?
      if let restored = restoring[route] {
        inherit(tree.backend)
        for tab in spaces.flatMap(\.tabs) { _ = TerminalRuntime.shared.view(for: tab) }
        restoreViews()
        restoring.removeValue(forKey: route)
        restored.presentation.forEach { forget($0.id) }
        self.restored(route)
        restoredSpace = restored.presentation.first?.id
      }
      let published = Set(spaces.filter { space in
        !isRestoring(space.id) && !space.tabs.isEmpty && space.tabs.allSatisfy { tab in
          !tab.isConnecting && tab.terminal.map(current.contains) == true
        }
      }.map(\.id))
      if !stopped, epoch == AppHelper.objects.epoch, workspace.helpers[endpoint] === self {
        let detached = workspace.helpers.values.filter { helper in
          helper !== self && helper.host == host
            && helper.detachedRoutes.contains { entry in entry.route == route && entry.presentation.contains { published.contains($0.id) && !helper.isRestoring($0.id) } }
        }
        for helper in detached { for id in published where !helper.isRestoring(id) { helper.forget(id) } }
        if !detached.isEmpty, let id = restoredSpace { workspace.selectSpace(id) }
      }
      spaces.flatMap(\.tabs).forEach(constrain)
      // Each tab's view draws its target (pty.open): the pane the tree gives it, or the login another helper observes.
      for tab in owned.filter({ $0.backend == tree.backend }).flatMap(\.tabs) { Self.show(tab.id, in: workspace) }
      placeholders.formIntersection(owned.flatMap(\.containers).map(\.id))
      for tab in spaces.flatMap(\.tabs) {
        guard let terminal = tab.terminal, let selection = selections.removeValue(forKey: terminal),
          workspace.selectedSpace == selection.space, workspace.activeTab?.id == tab.id
        else { continue }
        workspace.updateLayout { next in
          if let split = selection.split { _ = split.apply(to: &next, createdTab: tab.id) } else { _ = next.selectTab(tab.id) }
        }
        workspace.selectTab(tab.id)
      }
      for space in spaces {
        for tab in space.tabs {
          guard let terminal = tab.terminal, let from = following[terminal], from != space.id else { continue }
          following.removeValue(forKey: terminal)
          if selected == from { workspace.selectTab(tab.id) }
        }
      }
    }

    /// A window's layout as the view's: panes by their tabs' ids, each split's divider as the app's id for it (what a
    /// drag sends back with mux.resize_split), its first part's share of the split's extent.
    private func layout(_ layout: Api.MuxLayout, window: UInt16, route: Route, tree: Tree, fractions: inout [UUID: CGFloat]) throws -> PaneLayout {
      switch layout.cell {
      case .pane(let p):
        guard let pane = tree.panes[UInt64(p.id)] else { throw HelperFailure(code: "invalid_response", message: "Missing layout terminal") }
        return .pane(id(Key(route: route, entity: .node(pane.target ?? "#\(pane.id)"))))
      case .split(let split):
        let children = split.children
        guard children.count >= 2 else { throw HelperFailure(code: "invalid_response", message: "Invalid split layout") }
        let extent = { (child: Api.MuxLayout) in UInt64(split.axis == .columns ? child.cols : child.rows) }
        guard children.allSatisfy({ extent($0) > 0 }) else { throw HelperFailure(code: "invalid_response", message: "Invalid split layout") }
        let divider = layout.divider ?? 0
        // Each child splits off the rest after it, first to last, built from the last child back (no recursion per
        // child: a split's children are as many as its helper sends).
        // Ids are made in the order the recursive fold made them: each divider before the child it splits off.
        var identifiers: [UUID] = [], parts: [PaneLayout] = []
        for (index, child) in children.enumerated() {
          if index < children.count - 1 {
            let identifier = id(Key(route: route, entity: .divider(window, divider, index)))
            dividers[identifier] = (window, divider)
            identifiers.append(identifier)
          }
          parts.append(try self.layout(child, window: window, route: route, tree: tree, fractions: &fractions))
        }
        var combined = parts[parts.count - 1], rest = extent(children[children.count - 1])
        for index in stride(from: children.count - 2, through: 0, by: -1) {
          rest += extent(children[index])
          let total = rest + UInt64(children.count - index - 2)
          fractions[identifiers[index]] = CGFloat(extent(children[index])) / CGFloat(total)
          combined = .split(identifiers[index], split.axis == .rows ? .rows : .columns, parts[index], combined)
        }
        return combined
      default:
        throw HelperFailure(code: "invalid_response", message: "A layout cell this version does not know")
      }
    }
  }
#endif
