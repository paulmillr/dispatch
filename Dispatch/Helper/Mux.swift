import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import os

/// The mux part (spec "helper-local": each backend's tree is its own state, sent whole): what a workspace opens and asks on
/// a route (0: the local helper; a host's: the route ssh.open gave). Commands go out in the order they were made (spec:
/// commands keep a strict order, as input in mosh); each answer is its own.
enum Mux {
  /// What an open object hears: its newest state, the object's end (`.gone`: what it named ended), or the helper's end.
  enum Heard<State: Sendable>: Sendable {
    case state(State)
    case gone
    case lost
  }

  /// The route's backends and multiplexers, each time they change, until `close`.
  static func backends(route: UInt64, _ heard: @escaping @Sendable (Heard<Api.MuxBackends>) -> Void) async throws -> AppHelper.Objects.Key {
    try await open(.backends, route: route) { _, value in
      switch value {
      case .mux(.backends(let state))?: heard(.state(state.backends))
      case .mux(.gone)?: heard(.gone)
      case nil: heard(.lost)
      default: break
      }
    }
  }

  /// The route's backends once the helper has listed them (it lists them as it starts).
  static func backends(route: UInt64) async throws -> Api.MuxBackends { try await capture(route: route).value }

  static func capture(route: UInt64) async throws -> AppReplay.Received<Api.MuxBackends> {
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    let (values, more) = AsyncStream<AppReplay.Received<Heard<Api.MuxBackends>>>.makeStream()
    let object = try await backends(route: route) { more.yield(AppReplay.Received($0, consumer: "workspace.catalog")) }
    defer { close(object, route: route) }
    for await input in values {
      guard case .state(let state) = input.value else { throw LinkError.lost }
      if !state.backends.isEmpty, !state.multiplexers.isEmpty { return AppReplay.Received(state, application: input.application) }
    }
    throw LinkError.lost
  }

  /// A backend's tree, whole, each time it changes, until `close`.
  static func tree(_ backend: UInt16, route: UInt64, _ heard: @escaping @Sendable (Heard<Api.MuxTree>) -> Void) async throws -> AppHelper.Objects.Key {
    try await observe(.backend(.init(id: backend)), route: route, heard)
  }

  /// One pane's metadata, including an owned detached terminal outside workspace inventory.
  static func pane(_ pane: UInt16, route: UInt64, _ heard: @escaping @Sendable (Heard<Api.MuxTree>) -> Void) async throws -> AppHelper.Objects.Key {
    try await observe(.pane(.init(id: pane)), route: route, heard)
  }

  private static func observe(_ key: Api.MuxKey, route: UInt64, _ heard: @escaping @Sendable (Heard<Api.MuxTree>) -> Void) async throws -> AppHelper.Objects.Key {
    try await open(key, route: route) { _, value in
      switch value {
      case .mux(.tree(let state))?: heard(.state(state.tree))
      case .mux(.gone)?: heard(.gone)
      case nil: heard(.lost)
      default: break
      }
    }
  }

  private static func open(_ key: Api.MuxKey, route: UInt64, _ handler: @escaping AppHelper.Objects.Handler) async throws -> AppHelper.Objects.Key {
    let object = AppHelper.objects.open(route: route) { object, value in
      AppReplay.$object.withValue(object) { handler(object, value) }
    }
    var params = Api.MuxOpenParams(object: object.id, key: key)
    #if os(iOS)
    // The phone's upstream policies: bind its first topology and resize only the viewed tmux window. And it shows no
    // pane's `busy` (closing asks the helper), which changes with every tool an agent runs: each change sent the tree.
    params.features = ["sizes.steady", "topology.bound", "busy.omitted"]
    #endif
    do { try await send(Api.Commands.MuxOpen.self, params, route: route, epoch: object.epoch) } catch {
      AppHelper.objects.close(object)
      throw error
    }
    return object
  }

  /// An open's end (what `backends` or `tree` gave back).
  static func close(_ object: AppHelper.Objects.Key, route: UInt64) {
    AppHelper.release(object, Api.Commands.MuxClose.self, .init(object: object.id), route: route)
  }

  /// A mux command on `route`, in the order the caller made it: each goes once the one made before it went out (its call
  /// numbered); on the caller's executor up to its turn, so turns follow the caller.
  @discardableResult
  static func send<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64, epoch: UInt64? = nil, isolation: isolated (any Actor)? = #isolation) async throws -> C.Result
  where C: SendableMetatype, C.Params: Sendable, C.Result: Sendable {
    let admitted = try AppReplay.request()
    defer { AppReplay.complete(admitted) }
    let owner = epoch ?? AppHelper.objects.epoch
    let turn = turns.take()
    defer { turns.out(turn) }
    await turns.wait(turn)
    return try await AppHelper.call(command, params, route: route, epoch: owner, numbered: { _ in turns.out(turn) })
  }
  private static let turns = Turns()

  /// A node id as the mux part names nodes (the host's one u16 id space).
  static func node(_ id: UInt64) throws -> UInt16 {
    guard let node = UInt16(exactly: id) else { throw unsupported("Node \(id)") }
    return node
  }

  static func unsupported(_ what: String) -> HelperFailure {
    HelperFailure(code: "unsupported", message: what + " is not in the helper's mux part.")
  }
}

extension Mux {
  /// A backend's tree with what a view looks up in it: each node's parent and kind (session, window, pane), its key (its
  /// server's own object key, else its id), its name, and whether it is detached; `order` lists them as the tree does
  /// (each session, its windows, each window's panes; then the detached windows).
  struct Tree: Sendable, Equatable {
    enum Kind: Sendable { case session, window, pane }
    struct Node: Sendable {
      let id: UInt64
      let kind: Kind
      let parent: UInt64?
      let key: String
      let name: String
      let detached: Bool
    }
    let tree: Api.MuxTree
    let backend: UInt64
    let order: [Node]
    let nodes: [UInt64: Node]
    let windows: [UInt64: Api.MuxWindow]
    let panes: [UInt64: Api.MuxPane]
    /// Whether a view can take the tree, checked once here: every node id (sessions, windows, panes, and the backend's)
    /// and every session's and pane's key appears once, so each parent chain ends at the backend and each pane is one tab
    /// (a window's key may repeat: a window partly detached is also a detached window of the same tmux target, `@0`
    /// twice); each window's layouts name only its
    /// own panes, each once, at most `layoutLimit` of them. A tree that is not is a broken or hostile helper's (a host's helper
    /// says what it likes), and its consumers drop it whole.
    let valid: Bool
    /// The most panes one window's layout names (tmux's own windows hold far fewer).
    static let layoutLimit = 1024

    /// The longest pane directory a tree keeps (a host's path of any length would be walked parent by parent); a longer
    /// one is cut to it, as no file system names one longer (PATH_MAX).
    static let directoryLimit = 4096

    init(_ tree: Api.MuxTree, backend: UInt16) {
      let tree = Self.clipped(tree)
      self.tree = tree
      self.backend = UInt64(backend)
      var order: [Node] = [], windows: [UInt64: Api.MuxWindow] = [:], panes: [UInt64: Api.MuxPane] = [:]
      func add(_ id: UInt16, _ kind: Kind, _ parent: UInt16?, _ target: String?, _ name: String, _ detached: Bool) {
        order.append(Node(id: UInt64(id), kind: kind, parent: parent.map(UInt64.init), key: target ?? "#\(id)", name: name, detached: detached))
      }
      func window(_ w: Api.MuxWindow, parent: UInt16?) {
        add(w.id, .window, parent, w.target, w.name, w.detached)
        windows[UInt64(w.id)] = w
        for p in w.panes {
          add(p.id, .pane, w.id, p.target, p.title, p.detached)
          panes[UInt64(p.id)] = p
        }
      }
      for s in tree.sessions {
        add(s.id, .session, backend, s.target, s.name, s.detached)
        for w in s.windows { window(w, parent: s.id) }
      }
      for w in tree.detached { window(w, parent: nil) }
      (self.order, self.windows, self.panes) = (order, windows, panes)
      nodes = Dictionary(order.map { ($0.id, $0) }) { first, _ in first }
      var ids: Set<UInt64> = [UInt64(backend)], keys: Set<String> = []
      valid = order.allSatisfy { ids.insert($0.id).inserted && ($0.kind == .window || keys.insert($0.key).inserted) }
        && (tree.sessions.flatMap(\.windows) + tree.detached).allSatisfy(Self.laidOut)
    }

    /// `tree` with every pane's directory at most `directoryLimit` bytes (itself when none is longer).
    private static func clipped(_ tree: Api.MuxTree) -> Api.MuxTree {
      func long(_ w: Api.MuxWindow) -> Bool { w.panes.contains { ($0.directory?.count ?? 0) > directoryLimit } }
      guard tree.sessions.contains(where: { $0.windows.contains(where: long) }) || tree.detached.contains(where: long) else { return tree }
      func clip(_ w: Api.MuxWindow) -> Api.MuxWindow {
        var w = w
        for index in w.panes.indices where (w.panes[index].directory?.count ?? 0) > directoryLimit {
          w.panes[index].directory = w.panes[index].directory.map { Array($0.prefix(directoryLimit)) }
        }
        return w
      }
      var tree = tree
      for index in tree.sessions.indices { tree.sessions[index].windows = tree.sessions[index].windows.map(clip) }
      tree.detached = tree.detached.map(clip)
      return tree
    }

    /// Whether a window's layouts name only its own panes, each once, at most `layoutLimit` of them (walked without
    /// recursion).
    private static func laidOut(_ window: Api.MuxWindow) -> Bool {
      let own = Set(window.panes.map(\.id))
      for layout in [window.layout, window.visible].compactMap({ $0 }) {
        var waiting = [layout], leaves: Set<UInt16> = []
        while let next = waiting.popLast() {
          switch next.cell {
          case .pane(let pane):
            guard own.contains(pane.id), leaves.insert(pane.id).inserted, leaves.count <= layoutLimit else { return false }
          case .split(let split):
            guard split.children.count <= layoutLimit else { return false }
            waiting += split.children
          default: break
          }
        }
      }
      return true
    }

    /// Whether `node` is `root` or inside it. Bounded by the tree's size whatever its parents say.
    func under(_ node: UInt64, _ root: UInt64) -> Bool {
      sequence(first: node) { nodes[$0]?.parent }.prefix(nodes.count + 2).contains(root)
    }
    var focus: UInt64? { tree.focus.map(UInt64.init) }
    var key: String? { tree.key }
    /// The panes under `node`, in the tree's order.
    func panes(under node: UInt64) -> [Api.MuxPane] { order.compactMap { $0.kind == .pane && under($0.id, node) ? panes[$0.id] : nil } }
    static func == (a: Tree, b: Tree) -> Bool { a.backend == b.backend && a.tree == b.tree }
  }
}

extension Api.MuxPane {
  /// Its program's working directory as text; nil: unknown.
  var cwd: String? { directory.map { String(decoding: $0, as: UTF8.self) } }
}

extension Api.PtyGrid {
  /// A view's cells as the grid a pane is opened at (pty.open): none for a view that shows less than one of each (a split
  /// being made, an animation), as the Mac pane's resized() asks nothing then. The helper alone bounds a size (what the
  /// multiplexer can draw, mux.resize's check): one it refuses is the open's error, as it is mux.resize's.
  init?(columns: Int, rows: Int) {
    guard columns > 0, rows > 0 else { return nil }
    self.init(cols: UInt16(clamping: columns), rows: UInt16(clamping: rows))
  }
}

extension Api.MuxMultiplexer {
  /// The multiplexer as the app names it (settings keys, menus) and its id (mux_kind).
  var name: String { kind.name ?? "" }
  var mux: UInt64 { UInt64(kind.rawValue) }
}

/// Calls' turns in the order they were made: a turn goes once every earlier one went out (its call numbered, or it
/// ended before that). Only because a workspace's calls are issued from concurrent Tasks while the wire must keep their
/// issue order (spec: commands as input in mosh, strict order); answers stay independent.
final class Turns: Sendable {
  private struct State {
    var next: UInt64 = 0
    /// The earliest turn not out yet; the turns out after it.
    var floor: UInt64 = 0
    var out: Set<UInt64> = []
    var waiting: [UInt64: CheckedContinuation<Void, Never>] = [:]
  }
  private let state = OSAllocatedUnfairLock(initialState: State())

  func take() -> UInt64 {
    state.withLock { s in
      defer { s.next += 1 }
      return s.next
    }
  }

  func wait(_ turn: UInt64) async {
    await withCheckedContinuation { (wake: CheckedContinuation<Void, Never>) in
      let now = state.withLock { s -> Bool in
        if s.floor >= turn { return true }
        s.waiting[turn] = wake
        return false
      }
      if now { wake.resume() }
    }
  }

  func out(_ turn: UInt64) {
    let wake = state.withLock { s -> CheckedContinuation<Void, Never>? in
      guard turn >= s.floor else { return nil }
      s.out.insert(turn)
      for _ in 0..<s.out.count {
        guard s.out.remove(s.floor) != nil else { break }
        s.floor += 1
      }
      return s.waiting.removeValue(forKey: s.floor)
    }
    wake?.resume()
  }
}
