import AppKit
import os
import DispatchLink
import DispatchWire
import Term
import TermApple

/// A helper tab's terminal on the new helper (the local one's or a host's: its workspace's route): pty.open'ed by its
/// pane, its state drawn as pty.state sends it (the Swift terminal only draws: no pty and no parser here); keys, pastes,
/// the mouse and the wheel go back as pty commands, the view's grid as mux.resize.
@MainActor
final class PaneBackend: TerminalBackend {
  let session: Session
  private let renderer: NSView
  private weak var view: TerminalView?
  private let host: PaneHost
  /// The route its pane is on (0: the local helper), this app's id for the open pane (pty.open's object), the pane, its
  /// newest state.
  private(set) var route: UInt64
  private var owner: AppHelper.Objects.Key?
  /// Whether the helper holds `owner`: set by its first pty.open that succeeded. A refused open leaves nothing there,
  /// and a refused re-attach leaves the previous view held. Read in the owner's flight, after the opens before it.
  private var opened = OSAllocatedUnfairLock(initialState: false)
  private var object: UInt32 { owner?.id ?? 0 }
  private(set) var pane: UInt16?
  private(set) var state: Api.PtyState?
  private var version: UInt64 = 0
  /// The pane's history the helper pushes after its states (pty.history on this object), by first row, until it is in
  /// the drawn terminal's scrollback; the helper's position of the next row that goes there (nil: none yet); the version
  /// of the pane's first state (a push before it is another pane's that this object showed).
  private var history: [UInt64: Api.PtyHistory] = [:]
  private var filled: UInt64?
  /// The helper's first history row when `filled` was: a start that moved on to it since says the rows the terminal
  /// holds are not the helper's any more; one that did not, that nothing changed (a pane with no history yet).
  private var historyStarted: UInt64?
  /// The rows of another pane's screen this view still shows (it went on to another pane: a replacement session's after
  /// its old one's): they go into its scrollback above this pane's rows, as one terminal keeps a session's output when the
  /// next one starts (upstream 2dc162c9: a typed login's tab is one local terminal).
  private var kept: Int?
  /// The rows a view showed when it went back to this Mac's pane (`open`, returning), while that pane's states are blank:
  /// the typed login's viewer renders its final screen back there, but a state that came before it has nothing of it yet.
  private var returned: Int?
  /// The rows of the local pane this view showed, down to its cursor, when it went on to a host's pane (ssh typed in a
  /// local tab): given to that pane's terminal with its open (pty.open's above), which goes on below them as 0.1.9's
  /// one local terminal did; `continued` until that pane's first state says how many of them its screen still shows.
  private var above: [Api.PtyLine]?
  private var continued: [Api.PtyLine]?
  /// This Mac's rows behind `above`, which holds only blank rows of their widths: the host never gets this Mac's text
  /// (docs/security.md). Until that pane's first state places them (`overlay`).
  private var own: [Api.PtyLine]?
  /// This Mac's rows the view draws over the host's blank rows given in their place, by the host pane's row number: a
  /// typed login goes on below the local lines on the screen, as 0.1.9's one local terminal did, while the host holds
  /// blanks there. A row the host writes on is its own from then on; one pushed into the scrollback goes there as this
  /// Mac's; all go when the host's history starts past them (its scrollback cleared).
  private var overlay: (start: UInt64, rows: [UInt64: Api.PtyLine])?
  /// The view's scrollback above this pane's screen is another pane's (`kept` went there): none of this pane's history is
  /// in it, this pane follows from its newest row.
  private var followed = false
  /// The view's whole history is in the terminal's own scrollback (pushed after the main view, mosh.md:47), as a local
  /// terminal's is: it scrolls there (the scrollbar, a row asked for, the wheel, Find), not by the helper's view. Only
  /// once every row the newest state lists is there: rows still on their way (a burst's history comes some tens of
  /// milliseconds after its states) are the helper's to scroll, or a wheel would stop at the top of what came so far
  /// (UIBenchmarkTests testLiveTerminalInputAndScroll: an SSH login's view, its 2,000 rows pushed after its first wheel
  /// steps, stayed at the login's command line). The host reads it on the surface's queue.
  private let scrolling: OSAllocatedUnfairLock<Bool>
  private var local: Bool { filled.map { filled in state.map { filled >= $0.historyEnd } ?? false } ?? false }
  /// After `filled` or the state changed: the scrollbar from the terminal's own scrollback once it holds the history. A
  /// view the helper still scrolls (a wheel while rows were on their way) is taken over where it is: the terminal's
  /// viewport goes as many rows up from its screen as the helper's view was, and the helper's follows the output again.
  private func scrolled() {
    let on = local
    if on, !scrolling.withLock({ $0 }), let state, let top = state.top, top < state.historyEnd {
      let up = Int(clamping: state.historyEnd - top)
      session.locked { session.surface.terminal.scrollViewport(.bottom); session.surface.terminal.scrollViewport(.delta(-up)) }
      scroll(Int64(clamping: state.historyEnd))
      session.refresh()
    }
    scrolling.withLock { $0 = on }
  }
  private var since: UInt64 = 0
  private var scale: Double
  private var display: UInt32?
  /// The grid last asked for (mux.resize), the wheel's partial steps (pixels), the pointer (points, its keys) and the
  /// button held.
  private var asked: (cols: Int, rows: Int)?
  private var wheel = (x: 0.0, y: 0.0)
  private var pointer = (x: 0.0, y: 0.0, mods: Mods())
  private var held: Api.PtyButton?
  /// The viewer's settings, sent with each pty.open (pty.settings needs an open object).
  private var settings = Api.PtySettingsParams()
  /// Input waits for the command before it to go out (the link keeps no order between tasks), and for the pane's pty.open.
  private var queue: [Work] = []
  /// Input that did not go out (waiting for a pane, or refused by a route that ended): the next pane bound takes it.
  private var carried: [@Sendable @MainActor (PaneBackend) -> Void] = []
  private var binding: UInt64?
  private var closed = false
  private var detached = false
  private var exited = false
  private var metadata: Api.MuxPane?
  /// Whether the helper was told the pane is hidden (mux.show), and when this app last asked it for the hidden pane's
  /// screen (mux.read).
  private var hidden = false
  private var read: ContinuousClock.Instant?
  /// How long the helper follows a hidden pane after a read (helper/bin parts/pty/view.rs `FOLLOW`).
  static let following: Duration = .seconds(2)
  private var observation: AppHelper.Objects.Key?
  private let imageBlobs = PtyImageBlobs()
  private var imageRead: Task<Void, Never>?
  private var imageData: [Data: Data] = [:]
  private var images = MobileDrawing.Images()
  /// What the last state drawn left on the terminal's screen, for the next to draw only the rows that changed; nil
  /// once something else changed the screen (`show`'s history and scrolling, `regrid`): the next draw is whole.
  private var onScreen: MobileDrawing.Drawn?
  private static var openings: [AppHelper.Objects.Key: Task<Void, Never>] = [:]

  /// The view's tab is a workspace's on the new helper (it has a route); nil otherwise.
  static func make(view: TerminalView, renderer: NSView, scale: Double) -> PaneBackend? {
    let workspace = TerminalRuntime.shared.workspace
    let route: UInt64?
    switch view.presentation {
    case .workspace: route = workspace?.helper(containing: view.id)?.route
    case .standalone: route = 0
    }
    guard let config = TerminalRuntime.shared.config, let route else { return nil }
    if let target = view.target, target.epoch != AppHelper.objects.epoch { return nil }
    _ = clipboard
    let backend = PaneBackend(config: config, view: view, renderer: renderer, scale: scale, route: route)
    if let backend { TerminalRuntime.shared.engine?.register(backend) }
    if case .standalone = view.presentation {
      if let target = view.target {
        backend?.open(UInt64(target.pane), route: 0, epoch: target.epoch)
      } else { backend?.start(command: view.launchCommand, directory: view.directory) }
    }
    else if let workspace, let helper = workspace.helper(containing: view.id), !helper.isRestoring(view.id),
      let target = HelperWorkspace.target(of: view.id, in: workspace), target.route != helper.route || helper.pane(target.terminal) != nil {
      backend?.open(target.terminal, route: target.route, epoch: target.epoch)
    }
    return backend
  }

  /// Dialog terminals have the same helper I/O as tabs, with an owner outside workspace inventory.
  private func start(command: String?, directory: String) {
    detached = true
    let key = owner!, epoch = key.epoch
    Self.openings[key] = Task {
      defer { Self.openings[key] = nil }
      do {
        let listed = try await Mux.backends(route: route)
        guard let backend = listed.backends.first(where: { $0.kind == .native && !$0.external }) else { throw LinkError.lost }
        let (values, more) = AsyncStream<Mux.Heard<Api.MuxTree>>.makeStream()
        let object = try await Mux.tree(backend.id, route: route) { more.yield($0) }
        defer { Mux.close(object, route: route); more.finish() }
        var parent: UInt16?
        for await value in values {
          guard case .state(let tree) = value else { throw LinkError.lost }
          if let session = tree.sessions.first { parent = session.id; break }
        }
        guard let parent else { throw LinkError.lost }
        let created = try await Mux.send(Api.Commands.MuxCreate.self,
          .init(parent: parent, directory: Array(directory.utf8), command: command, wait: command != nil, detached: true), route: route, epoch: epoch)
        if closed {
          try await AppHelper.shared.send(Api.Commands.MuxKill.self, .init(node: created.pane), route: route, epoch: epoch)
        } else {
          open(UInt64(created.pane), route: route, epoch: epoch)
          let observation = try await Mux.pane(created.pane, route: route) { [weak self] value in
            DispatchQueue.main.async { MainActor.assumeIsolated {
              guard let self, !self.closed else { return }
              if case .state(let tree) = value { self.metadata = tree.sessions.flatMap(\.windows).flatMap(\.panes).first { $0.id == created.pane } }
            } }
          }
          if closed { Mux.close(observation, route: route) } else { self.observation = observation }
        }
      } catch { end() }
    }
  }

  private func end() {
    guard !exited else { return }
    exited = true
    view?.handle(.childExited)
  }

  private init?(config: Config, view: TerminalView, renderer: NSView, scale: Double, route: UInt64) {
    guard let session = try? Session(config: config, scale: scale, machine: System.machine.launch) else { return nil }
    (self.session, self.renderer, self.view, self.scale, self.route) = (session, renderer, view, scale, route)
    let scrolling = OSAllocatedUnfairLock(initialState: false)
    (self.scrolling, host) = (scrolling, PaneHost(view: view, local: scrolling))
    session.host(in: renderer)
    session.surface.host = host
    // Rows are drawn where the state has them: none wraps into the next.
    session.locked { session.surface.stream.handler.setMode(Mode("wraparound"), false) }
    settings = Self.settings(config, object: 0, cell: session.locked { session.surface.size.cell })
    register()
  }

  /// A new object for this view's pane (ids live as long as their helper does).
  private func register() {
    let pending = OSAllocatedUnfairLock(initialState: [(AppHelper.Objects.Key, Api.Notify?, Helper.Receipt?)]())
    owner = AppHelper.objects.open(route: route) { [weak self] key, value in
      let receipt = Helper.Receipt.current
      let first = pending.withLock { queue in
        if let previous = queue.last, previous.0 == key,
          previous.2?.source === receipt?.source,
          case .pty(.state(let before))? = previous.1, let old = before.state,
          case .pty(.state(let after))? = value, let state = after.state,
          after.version > before.version {
          // Only complete drawing/history values supersede one another. All other fields (including every input
          // mode, status and prediction) are barriers, as are events, end, owner and source changes.
          var drawing = old
          drawing.lines = state.lines; drawing.cursor = state.cursor; drawing.top = state.top
          drawing.historyStart = state.historyStart; drawing.historyEnd = state.historyEnd
          drawing.historyBlocks = state.historyBlocks; drawing.historyReflow = state.historyReflow
          var update = before
          update.version = after.version; update.state = after.state
          if drawing == state, update == after { queue[queue.count - 1] = (key, value, receipt); return false }
        }
        queue.append((key, value, receipt))
        return queue.count == 1
      }
      guard first else { return }
      AppReplay.receive { [weak self] in
        await MainActor.run { [weak self] in
          let values = pending.withLock { queue in defer { queue = [] }; return queue }
          for (key, value, receipt) in values {
            guard let self, self.owner == key else { continue }
            if case .pty(.state(let update))? = value, update.version <= self.version { continue }
            let scope = AppReplay.Scope(consumer: "pane.receive", epoch: key.epoch, route: key.route, object: UInt64(key.id))
            AppReplay.apply(scope, receipt: receipt, enqueue: { DispatchQueue.main.async(execute: $0) }) { [weak self] in
              MainActor.assumeIsolated {
                guard let self, self.owner == key else { return }
                self.receive(value)
              }
            }
          }
        }
      }
    }
    opened = .init(initialState: false)
    settings.object = object
  }

  /// A confirmed pane belongs to its helper's epoch and route; another owner retires its object before opening again.
  func open(_ terminal: UInt64, route: UInt64, epoch: UInt64) {
    guard !closed, epoch == AppHelper.objects.epoch, UInt16(exactly: terminal) != nil else { return }
    // A host route that ended takes no open (its objects ended with it, `receive(nil)`): the tab's next target, this
    // Mac's pane once its login's connection lets it go, opens it. Opened anyway, that open was never answered (live:
    // refused) and held the next one behind it, by which of the two the app handled first.
    guard !AppHelper.objects.ended(route, epoch: epoch) else { return }
    if self.route != route || owner?.epoch != epoch {
      // What the old object had in flight goes first; its own close does not: nothing follows a close on that object,
      // and on a route that is ending its reply comes whenever the route's end does.
      let old = owner
      let earlierOpening = old.flatMap { Self.openings[$0] }
      let earlierFlight = old.flatMap { Self.flights[$0] }
      let earlierReplies = earlierFlight?.replies ?? []
      above = Self.above(state, from: self.route, to: route)
      (own, overlay) = (above == nil ? nil : state.flatMap(Self.shown), nil)
      let returning = self.route != 0 && route == 0
      release()
      self.route = route
      leave(moving: true)
      // The typed login's viewer rendered its final screen back into this local pane. Its screen/history
      // are authoritative again; keeping the remote screen as extra history repeats the same transcript. While its
      // states are blank the view goes on showing what it showed (`returned`, `show`).
      if returning { (returned, kept) = (kept, nil) }
      (pane, version, asked, queue) = (nil, 0, nil, [])
      register()
      let key = owner!
      binding = terminal
      let flight = Self.flight(for: key)
      let earlierSender = flight.follow(earlierFlight)
      Self.openings[key] = Task {
        defer {
          Self.openings[key] = nil
          if flight.tasks.isEmpty, Self.flights[key] === flight { Self.flights[key] = nil }
        }
        await earlierOpening?.value
        await earlierSender?.value
        for reply in earlierReplies { await reply.value }
        guard !closed, !Task.isCancelled, key.epoch == AppHelper.objects.epoch, owner == key, let terminal = binding else { return }
        binding = nil
        attach(terminal)
      }
      return
    }
    if binding != nil { binding = terminal; return }
    attach(terminal)
  }

  private func attach(_ terminal: UInt64) {
    guard let pane = UInt16(exactly: terminal), pane != self.pane else { return }
    // What was typed before the first open goes to the pane after it.
    let held = queue
    // The state shown is the previous pane's until the new pane's first one.
    leave()
    (self.pane, queue, read) = (pane, [], nil)
    if let owner {
      let (route, epoch, object, opened) = (self.route, owner.epoch, self.object, self.opened)
      // Opened at the cells its view shows: a multiplexer that sizes a pane by its client attaches it there first. At its
      // own cell size: the first open is made while the view makes this pane, before the view's surface is set.
      let grid = view?.available(self.grid).flatMap { Api.PtyGrid(columns: Int($0.width), rows: Int($0.height)) }
      let above = above
      (self.above, continued) = (nil, above)
      send(owner: owner) { _ in
        try await AppHelper.shared.send(Api.Commands.PtyOpen.self, .init(object: object, pane: pane, grid: grid, above: above), route: route, epoch: epoch)
        opened.withLock { $0 = true }
      }
    }
    call(Api.Commands.PtySettings.self, settings)
    asked = nil
    resized()
    setOcclusion(session.locked { session.surface.visible }, presented: view?.isPresented == true && view?.window != nil)
    if let owner { for work in held { send(owner: owner, work) } }
    let again = carried
    carried = []
    for input in again { input(self) }
  }

  private func receive(_ value: Api.Notify?) {
    // The helper ended: the next one's tree opens the pane again, under a new object, its versions from the start.
    guard let value else {
      (pane, state, version, asked, queue, history, filled, historyStarted, followed, overlay) = (nil, nil, 0, nil, [], [:], nil, nil, false, nil)
      scrolled()
      if detached { end(); return }
      if !closed { register() }
      return
    }
    if case .pty(.event(let event)) = value { return happened(event.what, at: event.position) }
    if case .pty(.history(let pushed)) = value {
      guard state != nil, pushed.version >= since, MobileDrawing.admits(pushed.history) else { return }
      history[pushed.history.range.start] = pushed.history
      return draw()
    }
    // A state the view cannot draw (`MobileDrawing.admits`: a broken or hostile helper's numbers) is dropped whole.
    guard case .pty(.state(let update)) = value, update.version > version, update.state.map(MobileDrawing.admits) != false else { return }
    version = update.version
    // No state: the pane ended; its tab goes with the next tree.
    guard let state = update.state else { if detached { end() }; return }
    let before = self.state?.status.records, pointerBefore = self.state?.pointer, titleBefore = self.state?.title
    if let previous = self.state, previous.scrollbackLimits != state.scrollbackLimits {
      // The helper pushes the history again under this policy. No cached row from the old policy belongs to it. A view
      // that follows this pane from another's rows (kept, or kept and drawn) has none of this pane's history to drop:
      // it goes on following from the newest row, the other pane's rows stay (a new pane's second state carries the
      // view's policy: the rows a shell recovery kept were erased with it).
      if kept != nil { (history, since) = ([:], update.version) }
      else if followed { (history, filled, historyStarted, since) = ([:], state.historyEnd, state.historyStart, update.version) }
      else { (history, filled, historyStarted, kept, since) = ([:], nil, nil, nil, update.version) }
    }
    if self.state == nil { since = update.version }
    let imagesChanged = self.state?.images != state.images
    self.state = state
    if imagesChanged, !state.images.isEmpty || !imageData.isEmpty { loadImages(state.images) }
    scrolled()
    if state.status.records != before { view?.handle(.programStatus(Self.programs(state.status.records))) }
    // The pointer a program asks for (OSC 22), as the terminal engine reports one for a local terminal.
    if state.pointer != pointerBefore, let shape = MouseShape(pointer: Int(state.pointer.rawValue)) { view?.handle(.mouseShape(shape.name)) }
    // The title a program sets (OSC 0 or 2), likewise: it names the tab, as 0.1.9's local terminal's did.
    if state.title != titleBefore, !state.title.isEmpty { view?.handle(.title(state.title)) }
    draw()
    // A history in the terminal's scrollback has the terminal's own scrollbar (PaneHost).
    guard !local else { return }
    let start = min(state.historyStart, state.historyEnd), rows = UInt64(state.rows)
    let offset = max(state.top ?? state.historyEnd, start) - start
    view?.handle(.scrollbar(TerminalScrollState(total: state.historyEnd - start + rows, offset: offset, visible: rows)))
  }

  private func loadImages(_ values: [Api.PtyImage]) {
    imageRead?.cancel()
    let wanted = Set(values.map { Data($0.hash) })
    imageData = imageData.filter { wanted.contains($0.key) }
    guard let owner else { return }
    let (route, blobs) = (route, imageBlobs)
    let admitted: Bool
    do { admitted = try AppReplay.request() }
    catch { diagnostic("Image read was not admitted: \(String(describing: error))"); return }
    imageRead = Task { [weak self] in
      defer { AppReplay.complete(admitted) }
      do {
        try await blobs.read(values, route: route, view: owner) { [weak self] bytes in
          Task { @MainActor [weak self] in
            guard let self, !self.closed, self.owner == owner, self.state?.images == values else { return }
            self.imageData = bytes
            self.draw()
          }
        }
      } catch is CancellationError {} catch {
        diagnostic("Image read failed: \(String(describing: error))")
      }
    }
  }

  /// Draws the newest state and history at most once a display frame, the main queue free in between: a pane that
  /// streams (a 23 MB cat) sends states faster than a screen shows them, and drawing every one held the main queue for
  /// seconds (spec: a huge stream is sampled and drawn periodically, not redrawn per update).
  private func draw() {
    guard drawing == nil else { return }
    let at = max(drawn.advanced(by: Self.frame), .now)
    drawing = at
    DispatchQueue.main.asyncAfter(deadline: .now() + Self.seconds(ContinuousClock.now.duration(to: at))) { [weak self] in
      // A read drew this state already (`drawPending`), and a frame scheduled since is the next one's: nothing to draw.
      guard let self, drawing == at else { return }
      (drawing, drawn) = (nil, .now)
      show()
    }
  }
  private var drawing: ContinuousClock.Instant?
  private var drawn = ContinuousClock.now
  /// One frame of a 60 Hz display.
  private static let frame = Duration.milliseconds(16)
  private static func seconds(_ duration: Duration) -> Double { Double(duration.components.seconds) + Double(duration.components.attoseconds) / 1e18 }

  /// The newest state drawn, the pushed history that goes on the terminal's scrollback first: rows from `filled` on, in
  /// order, as far as the blocks held go without a gap (spec: the main view first, its history after). When nothing the
  /// terminal holds is the helper's any more (it cleared its history, a resize numbered it anew: its first row moved on
  /// past or onto what was filled) or nothing is there yet, the scrollback starts over at the helper's first row: every
  /// row in it is this pane's, once. A pane with no history yet changes nothing there. A view that went on from
  /// another pane keeps what it showed (`kept`) and follows this one from its newest row.
  private func show() {
    guard var state else { return }
    // A view back on this Mac's pane goes on showing what it showed while that pane's states are blank (no history,
    // nothing down to the cursor): the typed login's viewer renders its final screen there after them. Should the view
    // move on first (a replacement session's pane), it keeps those rows (`leave`), instead of a blank screen's.
    // So does a view whose tab waits for a reconnect (its route went, the strip offers Reconnect): this Mac's pane
    // shows the login's ssh, not what the tab showed, and the reconnect moves the view on to its replacement session.
    if filled == nil, returned != nil {
      if state.historyEnd == state.historyStart, Self.shown(state) == nil { return }
      if let id = view?.id, TerminalRuntime.shared.hosts.reconnect.state(for: id) != nil { return }
      returned = nil
    }
    var at = filled ?? 0, rows: [Api.PtyLine] = []
    if let lines = kept {
      // What the view showed stays: its rows scroll into the scrollback; this pane follows from its newest row. Rows
      // this pane's terminal took (`above`, blank: never this Mac's text) hold their place on its screen: only those
      // that scrolled off it since go up, the view draws its own rows over the blank ones still there (`overlay`), and
      // the pane is followed from the first row after those that scrolled off.
      let off = continued.flatMap { Self.scrolled($0, in: state) }
      session.locked { session.surface.terminal.scrollUp(off ?? lines) }
      onScreen = nil
      if let off, let own, own.count > off {
        overlay = (state.historyStart, Dictionary(own.indices.dropFirst(off).map { (state.historyStart + UInt64($0), own[$0]) },
                                                  uniquingKeysWith: { first, _ in first }))
      }
      (kept, continued, own, at, followed) = (nil, nil, nil, off.map { state.historyStart + UInt64($0) } ?? state.historyEnd, true)
    } else if filled == nil || at < state.historyStart || (at == state.historyStart && historyStarted != state.historyStart) {
      session.locked { session.surface.terminal.eraseDisplay(.scrollback, protected: false) }
      (at, followed, onScreen) = (state.historyStart, false, nil)
    }
    let first = at
    for block in history.values.sorted(by: { $0.range.start < $1.range.start }) {
      guard block.range.start <= at else { break }
      rows += block.lines.dropFirst(Int(at - min(at, block.range.start)))
      at = max(at, block.range.end)
    }
    if let start = overlay?.start {
      if state.historyStart > start || overlay?.rows.isEmpty == true {
        overlay = nil
      } else {
        rows = rows.enumerated().map { overlaid($1, at: first + UInt64($0)) }
        // Screen rows are numbered after the history only on the primary screen, unscrolled.
        if !state.flags.alt, state.top == nil {
          state.lines = state.lines.enumerated().map { overlaid($1, at: state.historyEnd + UInt64($0)) }
        }
      }
    }
    // History goes onto the scrollback a screenful at a time, for at most half a frame: the rest the next frame (a
    // 23 MB burst's history pushed at once held the main queue for over a second).
    let started = ContinuousClock.now, screen = max(Int(state.rows), 1)
    var pushed = 0, whole = false
    session.locked {
      for start in stride(from: 0, to: rows.count, by: screen) where started.duration(to: .now) < Self.frame / 2 {
        MobileDrawing.push(Array(rows[start..<min(start + screen, rows.count)]), on: session.surface)
        pushed = min(start + screen, rows.count)
        onScreen = nil
      }
      whole = MobileDrawing.draw(state, on: session.surface, over: &onScreen)
      images.draw(state.images, blobs: imageData, on: session.surface)
    }
    at = pushed < rows.count ? first + UInt64(pushed) : at
    // Rows pushed into the scrollback are there for good, this Mac's among them.
    if let kept = overlay?.rows.filter({ $0.key >= at }) { overlay?.rows = kept }
    (filled, historyStarted, history) = (at, state.historyStart, history.filter { $0.value.range.end > at })
    scrolled()
    // A whole draw marks every row; rows drawn alone marked themselves.
    if whole { session.refresh() } else { session.pump() }
    if pushed < rows.count { draw() }
  }

  /// A pane's rows a terminal can go on below: its primary screen's, unscrolled, down to its cursor (the cursor's row
  /// too when something is on it).
  private static func shown(_ state: Api.PtyState) -> [Api.PtyLine]? {
    guard !state.flags.alt, state.top == nil, let cursor = state.cursor else { return nil }
    let count = Int(cursor.y) + (cursor.x > 0 ? 1 : 0)
    return count > 0 && count <= state.lines.count ? Array(state.lines.prefix(count)) : nil
  }

  /// The rows a pane opened on `to` starts with when the view showed `state` on `from`: none but for a typed login (this
  /// Mac's pane going to a host's), whose host gets as many rows as the tab showed, blank. The remote screen's geometry
  /// is the same, and what the tab showed before the session stays on this Mac (drawn over those blanks here:
  /// `overlay`), never sent to the host (as 0.1.11 sent only blank rows for them).
  static func above(_ state: Api.PtyState?, from: UInt64, to: UInt64) -> [Api.PtyLine]? {
    guard from == 0, to != 0 else { return nil }
    return state.flatMap(shown).map { $0.map { Api.PtyLine(cols: $0.cols) } }
  }

  /// The host's row numbered `position` as the view shows it: this Mac's own row (`overlay`) while the host still has the
  /// blank row given in its place; a row the host wrote on is the host's from then on.
  private func overlaid(_ line: Api.PtyLine, at position: UInt64) -> Api.PtyLine {
    guard let mine = overlay?.rows[position] else { return line }
    if line.text.allSatisfy({ $0 == 0 || $0 == 0x20 }) { return mine }
    overlay?.rows[position] = nil
    return line
  }

  /// How many of `rows` (given to this pane's terminal with its open) scrolled off its screen into its history, when
  /// the rest are its top rows; nil when they are not there (a terminal that did not take them).
  private static func scrolled(_ rows: [Api.PtyLine], in state: Api.PtyState) -> Int? {
    func text(_ line: Api.PtyLine) -> ArraySlice<UInt8> { line.text.prefix((line.text.lastIndex { $0 != 0 && $0 != 0x20 } ?? -1) + 1) }
    let off = Int(clamping: min(state.historyEnd - min(state.historyStart, state.historyEnd), UInt64(rows.count)))
    return zip(rows.dropFirst(off), state.lines).allSatisfy { text($0) == text($1) } && state.lines.count >= rows.count - off ? off : nil
  }

  /// The pane this view showed is left for another: its rows on the view are kept (`kept`), nothing else of it.
  /// `moving`: to another route's pane (`open`), not the next pane bound on this route (`attach`).
  private func leave(moving: Bool = false) {
    // Left for another route while this Mac's pane was still blank: what the view showed before it is what it shows.
    if moving, let rows = returned { (kept, returned) = (rows, nil) }
    else if let state { kept = Int(state.cursor.map { $0.y + 1 } ?? state.rows) }
    // No state of the pane it leaves (that pane ended, or none came yet): the rows the view itself shows, down to its
    // cursor, as a state's would be.
    else if kept == nil, returned == nil, let cursor = session.locked({ session.surface.terminal.cursorViewport }) {
      let rows = Int(cursor.y) + (cursor.x > 0 ? 1 : 0)
      if rows > 0 { kept = rows }
    }
    (state, history, filled, historyStarted, followed) = (nil, [:], nil, nil, false)
    scrolled()
  }

  /// A new grid moves no rows between the drawn screen and its scrollback (as Ghostty resizes, fewer rows send the top
  /// ones into the scrollback, more bring its rows back when the cursor is on the bottom row): the screen is cleared and
  /// its cursor homed first, then the newest state drawn again.
  private func regrid(_ change: () -> Void) {
    session.locked {
      session.surface.terminal.eraseDisplay(.complete, protected: false)
      session.surface.terminal.setCursorPos(1, 1)
    }
    onScreen = nil
    change()
    show()
  }

  /// What the pane's program did, taken as the old surface host took it (SwiftHost): a copy to the pasteboard by the
  /// clipboard policy, a read refused (the policy denied OSC 52 reads), a command's end to the tab. Notifications and
  /// resize requests it did not act on.
  private func happened(_ what: Api.PtyHappened, at position: UInt64) {
    switch what {
    case .copy(let copy): if view != nil, let text = Self.text(copy.contents) { TerminalClipboard.programWrite(text) }
    case .paste: call(Api.Commands.PtyClipboard.self, .init(object: object, event: position, contents: nil))
    case .step(.end(let end)): view?.handle(.commandFinished(exitCode: end.code.map(Int.init)))
    default: break
    }
  }

  /// A multiplexer's own clipboard (tmux's: no pane) to the pasteboard, by the one rule every tab follows; heard once.
  private static let clipboard = AppHelper.objects.listen(part: Api.Commands.PtyOpen.part) { notify, route in
    guard case .pty(.event(let event)) = notify, event.object == nil, case .copy(let copy) = event.what,
          let text = text(copy.contents) else { return }
    if route == 0 {
      TerminalClipboard.programWrite(text)
      return
    }
    let epoch = AppHelper.objects.epoch
    DispatchQueue.main.async {
      MainActor.assumeIsolated {
        guard TerminalRuntime.shared.helpers.values.contains(where: { helper in
          helper.route == route && helper.epoch == epoch && !helper.stopped && helper.granted?.contains("tmux") == true
        }) else { return }
        TerminalClipboard.programWrite(text)
      }
    }
  }

  /// A copy's plain text (the policy's only type), bounded to 8 MiB.
  private nonisolated static func text(_ contents: [Api.PtyData]) -> String? {
    contents.first { $0.mime == "text/plain" && $0.data.count <= 8 << 20 }.map { String(decoding: $0.data, as: UTF8.self) }
  }

  /// The state's OSC 7501 records as the tab's program status, as the old engine listed them (ProgramStatusRecords.all):
  /// a record with no app takes its nearest ancestor's (ids are /-separated paths, "" the root), root first, then by
  /// id, each with its report counter (pty_record.serial: the old ProgramStatus.serial).
  /// Only records a terminal can make count: at most 256, each id at most 128 bytes in at most 8 parts (the helper's
  /// terminal keeps no other). A host's state may carry any, and an id of millions of parts made this quadratic.
  static func programs(_ all: [Api.PtyRecord]) -> [ProgramStatus] {
    let records = all.prefix(256).filter { $0.id.utf8.count <= 128 && $0.id.utf8.lazy.filter { $0 == UInt8(ascii: "/") }.count < 8 }
    let apps = Dictionary(records.map { ($0.id, $0.app) }, uniquingKeysWith: { first, _ in first })
    let text = { (s: String) in s.isEmpty ? nil : s }
    return records.compactMap { r in
      guard let state = ProgramStatus.State(rawValue: r.activity.name ?? "") else { return nil }
      let parts = r.id.split(separator: "/").map(String.init)
      let ancestors = (0..<parts.count).reversed().map { parts[..<$0].joined(separator: "/") }
      let app = ([r.app] + ancestors.map { apps[$0] ?? "" }).first { !$0.isEmpty }
      return ProgramStatus(id: r.id, state: state, kind: r.need.flatMap { ProgramStatus.Kind(rawValue: $0.name ?? "") }, progress: r.progress,
                           app: app, title: text(r.title), message: text(r.message), serial: r.serial)
    }.sorted { $0.id < $1.id }
  }

  /// A command to send: given `out`, which it calls once its call went out (numbered) to let the next one go without
  /// waiting for its reply; one that never calls it (pty.open, a close) is waited for whole.
  typealias Work = @Sendable (_ out: @escaping @Sendable () -> Void) async throws -> Void

  /// Sends in order, each once the one before it went out (spec: keystrokes an append-only, strict-order stream, as
  /// ssh streams them; waiting for each reply cost a round trip per key). A failed command is dropped, alone (the next
  /// state shows what the pane has).
  private func send(owner: AppHelper.Objects.Key, _ work: @escaping Work) {
    guard owner.epoch == AppHelper.objects.epoch else { return }
    guard pane != nil else { queue.append(work); return }
    Self.flight(for: owner).append(ordered: work)
  }

  private static func flight(for owner: AppHelper.Objects.Key) -> Flight {
    if let current = flights[owner] { return current }
    let flight = Flight(gate: {
      guard owner.epoch == AppHelper.objects.epoch else {
        Self.flights[owner]?.cancel()
        return false
      }
      return true
    }, idle: { Self.flights[owner] = nil }) { next in
      let (out, went) = AsyncStream<Void>.makeStream()
      let reply = Task {
        try? await next { went.finish() }
        went.finish()
      }
      for await _ in out {}
      return { await reply.value }
    }
    flights[owner] = flight
    return flight
  }

  /// Every pane's sends in flight: runtime stops the helper only after its pane closes went out. Accepted commands
  /// keep their original object while a replacement opens on another route.
  private typealias Flight = HelperInputQueue<Work>
  private static var flights: [AppHelper.Objects.Key: Flight] = [:]
  /// Admit queued pane commands before their route closes. Their replies may need that close
  /// (a remote pty.close can finish as "lost" only after ssh.close), so join senders only.
  static func flush(route: UInt64, epoch: UInt64) async {
    for _ in 0... {
      let senders = flights.filter { $0.key.route == route && $0.key.epoch == epoch }.compactMap { $0.value.sending }
      guard !senders.isEmpty else { return }
      for task in senders { await task.value }
    }
  }

  static func drain(route: UInt64? = nil, epoch: UInt64? = nil) async {
    for _ in 0... {
      let tasks = Array(openings).filter { (route == nil || $0.key.route == route) && (epoch == nil || $0.key.epoch == epoch) }.map(\.value)
        + Array(flights).filter { (route == nil || $0.key.route == route) && (epoch == nil || $0.key.epoch == epoch) }.flatMap { $0.value.tasks }
      guard !tasks.isEmpty else { return }
      for task in tasks { await task.value }
    }
  }

  /// Only to the helper the pane's object is open on (`AppHelper.send`): one that ended takes nothing more, and the next
  /// one's tree opens the pane again under a new object.
  private func call<C: Api.Call>(_ command: C.Type, _ params: C.Params) where C: SendableMetatype, C.Params: Sendable {
    guard let owner else { return }
    let epoch = owner.epoch
    let route = self.route
    send(owner: owner) { out in try await AppHelper.shared.send(C.self, params, route: route, epoch: epoch, numbered: { _ in out() }) }
  }

  /// Input (keys, pastes) goes to the pane the view is bound to once it can go out: what waits for a pane, or what a
  /// route that ended refused before it left the app (AppHelper admit), goes to the next pane bound, first and in order,
  /// as upstream's local pane, where its ssh ran, got what was typed after the remote end. What went out is not sent again.
  private func input<C: Api.Call>(_ command: C.Type, _ params: @escaping @Sendable (UInt32) -> C.Params) where C: SendableMetatype, C.Params: Sendable {
    guard let owner, pane != nil else { return carry(command, params) }
    let (epoch, route, object) = (owner.epoch, self.route, self.object)
    send(owner: owner) { [weak self] out in
      do { try await AppHelper.shared.send(C.self, params(object), route: route, epoch: epoch, numbered: { _ in out() }) }
      catch LinkError.routeEnded { await self?.carry(command, params) }
    }
  }
  private func carry<C: Api.Call>(_ command: C.Type, _ params: @escaping @Sendable (UInt32) -> C.Params) where C: SendableMetatype, C.Params: Sendable {
    carried.append { $0.input(command, params) }
  }

  /// Its pane's helper ended: what was typed for a pane and held goes, never to whatever pane a new helper numbers
  /// the same.
  func dropHeld() { (carried, queue) = ([], []) }

  /// The cells the view can show are the pane's size. Never the grid drawn: that is the tree's (another client can
  /// hold it smaller), and asking for it back turned every tree into another request (two queued sizes alternated).
  /// It goes as its workspace's operation (HelperWorkspace.resize), as the old resize did.
  private func resized() {
    guard let pane, let owner, owner.epoch == AppHelper.objects.epoch, let view, view.tmuxGrid == nil, let size = view.availableSize else { return }
    let helper = TerminalRuntime.shared.workspace?.helper(containing: view.id)
    guard detached || (helper?.route == route && helper?.epoch == owner.epoch) else { return }
    let grid = (cols: Int(size.width), rows: Int(size.height))
    guard asked.map({ $0 != grid }) ?? true, grid.cols > 0, grid.rows > 0 else { return }
    asked = grid
    if detached {
      call(Api.Commands.MuxResize.self, .init(node: pane, cols: UInt16(clamping: grid.cols), rows: UInt16(clamping: grid.rows)))
    } else { helper?.resize(UInt64(pane), to: (cols: UInt16(clamping: grid.cols), rows: UInt16(clamping: grid.rows))) }
  }

  // MARK: TerminalBackend

  func configure(_ config: Config) {
    regrid { session.configure(config) }
    let next = Self.settings(config, object: object, cell: session.locked { session.surface.size.cell })
    if next != settings {
      settings = next
      if pane != nil { call(Api.Commands.PtySettings.self, settings) }
    }
    resized()
  }

  private var program: Api.MuxPane? {
    if detached { return metadata }
    guard let pane, let id = view?.id else { return nil }
    return TerminalRuntime.shared.workspace?.helper(containing: id)?.pane(UInt64(pane))
  }

  var foregroundPID: UInt64 { UInt64(program?.foreground.first?.pid ?? 0) }
  /// A program holds the terminal. On this Mac, as 0.1.9's terminal had it: one other than the shell (the session
  /// leader) is in the tty's foreground group, so a job in the background or stopped with ⌃Z is not one (`jobs` names
  /// it). On a host: the helper's close check (busy).
  var needsConfirmQuit: Bool {
    guard !exited, let program else { return !exited }
    guard route == 0, !program.foreground.isEmpty else { return program.busy ?? true }
    return program.foreground.contains { member in
      let pid = pid_t(bitPattern: member.pid)
      let session = System.process("session", pid) { getsid(pid) }
      return session > 0 && session != pid
    }
  }
  /// The programs besides its shell on this terminal's tty, by their executables' names. On this Mac every other
  /// process on it, running, in the background or stopped (0.1.9 AgentProcess.jobs); on a host, the tty's foreground
  /// group while the helper finds the pane busy. None at an idle shell.
  var jobs: [String] {
    guard let program, program.busy == true else { return [] }
    if route == 0, let first = program.foreground.first, let tty = AgentProcess.info(pid_t(bitPattern: first.pid))?.tty,
       let names = AgentProcess.jobs(device: tty) { return names }
    return program.foreground.map(\.name)
  }
  /// A program reads the mouse (the pane's mouse mode): its clicks go to it rather than the terminal's menu.
  /// The pane's pty reads a password (its state's status, canonical mode with echo off): secure input and a lock.
  var passwordInput: Bool { state?.status.passwordInput ?? false }
  var mouseCaptured: Bool { (state?.mouse ?? .off) != .off }
  /// A full-screen program shows (the alternate screen), whose screen ⌘K cannot clear.
  var alternateScreen: Bool { state?.flags.alt ?? false }
  var hasSelection: Bool { session.locked { session.surface.hasSelection } }
  var grid: TerminalGrid {
    session.locked {
      let s = session.surface.size, g = session.surface.terminal.grid
      return TerminalGrid(columns: g.cols, rows: g.rows, cellWidth: s.cell.width, cellHeight: s.cell.height, width: s.screen.width, height: s.screen.height)
    }
  }

  /// After what waits for the pane, and only to the helper it is open on (`AppHelper.release`).
  func close() {
    guard !closed else { return }
    closed = true
    release()
    session.close()
  }

  private func release() {
    imageRead?.cancel(); imageRead = nil
    imageData.removeAll()
    session.locked { session.surface.terminal.projectImages([]) }
    binding = nil
    if let observation { Mux.close(observation, route: route); self.observation = nil }
    let owner = self.owner
    self.owner = nil
    if let owner { let blobs = imageBlobs; Task { await blobs.clear(view: owner) } }
    if let owner, let epoch = AppHelper.objects.close(owner), pane != nil {
      let (route, object, opened) = (self.route, owner.id, self.opened)
      // The close the helper is owed: none if no open of this object succeeded (it would refuse a close of an object
      // this client does not own). Its sender goes on once it is sent: a replacement's open waits for that sender, not
      // for this reply (`open`).
      send(owner: owner) { out in
        guard opened.withLock({ $0 }) else { return }
        try await AppHelper.shared.send(Api.Commands.PtyClose.self, .init(object: object), route: route, epoch: epoch, closing: owner, numbered: { _ in out() })
      }
      if detached, let pane { send(owner: owner) { _ in try await AppHelper.shared.send(Api.Commands.MuxKill.self, .init(node: pane), route: route, epoch: epoch) } }
    }
  }
  func setFocus(_ focused: Bool) { session.setFocus(focused) }
  func setOcclusion(_ visible: Bool, presented: Bool) {
    session.setVisible(visible, release: presented ? .onMemoryPressure : .afterRetention)
    guard let pane else { return }
    let route = self.route
    guard let owner else { return }
    hidden = !visible
    send(owner: owner) { _ in try await AppHelper.shared.show(pane, visible, route: route, epoch: owner.epoch) }
  }
  /// The app reads the hidden pane's screen: the helper sends its newest state and follows it for `following`; reads
  /// in a row ask again once half of that passed, so it keeps following while they go on. Not a show: its alerts,
  /// visit and focus stay.
  func screenRead() {
    guard hidden, let pane, let owner else { return }
    let now = ContinuousClock.now
    if let read, read.duration(to: now) < Self.following / 2 { return }
    read = now
    let route = self.route
    send(owner: owner) { _ in try await AppHelper.shared.send(Api.Commands.MuxRead.self, .init(pane: pane), route: route, epoch: owner.epoch) }
  }
  /// The helper sends this pane's states at the hidden rate: hidden, and not read within `following`.
  var paced: Bool { hidden && pane != nil && !(read.map { $0.duration(to: .now) < Self.following } ?? false) }
  func setContentScale(_ scale: Double) {
    self.scale = scale
    regrid { session.setScale(scale) }
    resized()
  }
  func setSize(width: UInt32, height: UInt32) {
    session.layer.frame = renderer.frame
    regrid { session.setSize(width: Int(width), height: Int(height)) }
    resized()
  }
  func setDisplayID(_ display: UInt32) {
    defer { self.display = display }
    if let previous = self.display, previous != display { session.relink() }
  }
  func relink() { session.relink() }
  func refresh() { session.refresh() }

  func key(_ key: TerminalKey) -> Bool {
    guard let value = Self.key(key) else { return false }
    let mods = Self.mods(key.mods), consumed = Self.mods(key.consumed)
    let action = key.action == .press ? Api.PtyAction(rawValue: 0) : key.action == .`repeat` ? Api.PtyAction(rawValue: 1) : Api.PtyAction(rawValue: 2)
    let (text, composing, base) = (key.text ?? "", key.composing, Term.Key(macKeycode: key.keycode).codepoint)
    input(Api.Commands.PtyKey.self) { .init(object: $0, key: value, action: action, mods: mods, consumed: consumed, text: text, composing: composing, base: base) }
    if key.action != .release { session.locked { session.surface.terminal.scrollViewport(.bottom) } }
    return true
  }
  func translationMods(_ mods: Mods) -> Mods { session.locked { session.surface.translationMods(mods) } }
  func preedit(_ text: String) { session.locked { session.surface.setPreedit(Array(text.utf8)) }; session.pump() }
  func imePoint() -> (x: Double, y: Double, width: Double, height: Double) { session.locked { session.surface.imePoint() } }
  func text(_ text: String) { input(Api.Commands.PtyPaste.self) { .init(object: $0, text: text) } }
  /// Bytes typed as they are, not pasted (Settings › Tabs & spaces › Startup command: its line and Return); before the
  /// pane's first open they wait for it, as typed keys do.
  func type(_ bytes: [UInt8]) { input(Api.Commands.PtySend.self) { .init(object: $0, bytes: bytes) } }

  /// The program's mouse events go to it (pty.mouse); otherwise the view selects, as before.
  func mouseButton(_ state: Surface.MouseButtonState, _ button: MouseEvent.Button, mods: Mods) -> Bool {
    guard reporting(mods), let button = Self.button(button) else {
      defer { session.pump() }
      return session.locked { session.surface.mouseButton(state, button, mods: mods) }
    }
    held = state == .press ? button : nil
    mouse(state == .press ? 0 : 2, button, mods)
    return true
  }
  func mousePos(x: Double, y: Double, mods: Mods) {
    pointer = (x, y, mods)
    session.locked { session.surface.mousePos(x: x, y: y, mods: mods) }
    session.pump()
    // Motion: with a button held in button mode, always in any mode.
    let mode = state?.mouse.rawValue ?? 0
    if reporting(mods), mode == 4 || mode == 3 && held != nil { mouse(1, held, mods) }
  }
  /// The wheel's whole steps, in cells, on both axes (positive: left, up); the helper picks what they do (the program's
  /// mouse, the alternate screen's arrows or the view's history), unless the history is in this terminal's scrollback and
  /// the program takes no wheel: then it scrolls here. `mods` bit 0: precise (pixel) deltas.
  func mouseScroll(x: Double, y: Double, mods: Int32) {
    let (size, config) = session.locked { (session.surface.size, session.surface.config.scrollMultiplier) }
    let precise = mods & 1 != 0, width = Double(max(size.cell.width, 1)), height = Double(max(size.cell.height, 1))
    // As the drawn terminal took it (Term's Surface.mouseScroll): a vertical notch is at least a row times the discrete
    // multiplier and its pixels count times the precise one; a horizontal notch is a column and its pixels count as
    // they are. Partial cells carry over to the next event.
    wheel.x += precise ? x : x.rounded() * width
    wheel.y += y == 0 ? 0 : precise ? y * config.precision : (y > 0 ? max(y, 1) : min(y, -1)) * height * config.discrete
    let columns = Int((wheel.x / width).rounded(.towardZero)), rows = Int((wheel.y / height).rounded(.towardZero))
    guard columns != 0 || rows != 0 else { return }
    wheel = (wheel.x - Double(columns) * width, wheel.y - Double(rows) * height)
    if local, !reporting(pointer.mods), state?.flags.alt != true {
      // The history is this terminal's: its rows scroll here, up into the scrollback for a positive step.
      if rows != 0 { session.locked { session.surface.terminal.scrollViewport(.delta(-rows)) }; session.refresh() }
      return
    }
    // The helper scrolls its view, drawn on the terminal's screen: the terminal shows its screen, not rows of its own
    // scrollback a scroll there left it at.
    session.locked { session.surface.terminal.scrollViewport(.bottom) }
    let at = cell()
    call(Api.Commands.PtyWheel.self, .init(object: object, horizontal: Int32(clamping: columns), vertical: Int32(clamping: rows), mods: Self.mods(pointer.mods),
                                            column: at.column, row: at.row, x: at.x, y: at.y))
  }
  func bindingAction(_ action: String) -> Bool {
    if action.hasPrefix("paste_") {
      paste(TerminalClipboard.read())
      return true
    }
    if !local, action.hasPrefix("scroll_to_row:"), let row = Int64(action.dropFirst("scroll_to_row:".count)), let state {
      let (target, over) = Int64(clamping: state.historyStart).addingReportingOverflow(row)
      scroll(over ? (row < 0 ? .min : .max) : target)
      return true
    }
    defer { session.pump() }
    return session.locked { session.surface.bindingAction(Array(action.utf8)) }
  }

  /// Whether pasting `text` cannot run anything by itself: with bracketed paste on, it holds no end marker; off, no
  /// line break either (`Paste.isSafe`; the iPhone's `MobilePaneFeed.safe` is the same rule).
  static func pasteIsSafe(_ text: String, bracketed: Bool) -> Bool {
    let bytes = Array(text.utf8)
    return bracketed ? bytes.firstRange(of: Array("\u{1B}[201~".utf8)) == nil : Paste.isSafe(bytes)
  }

  /// The sheet a paste of `text` asks with before it goes (Cancel first, Paste second); nil: it goes at once (safe, or
  /// Settings `approves` unsafe pastes automatically).
  static func pasteConfirmation(_ text: String, bracketed: Bool, approves: Bool) -> NSAlert? {
    guard !pasteIsSafe(text, bracketed: bracketed), !approves else { return nil }
    let alert = NSAlert()
    alert.messageText = "Paste text that could run commands?"
    alert.informativeText = "This paste contains line breaks or terminal control sequences that could execute commands immediately."
    alert.addButton(withTitle: "Cancel")
    alert.addButton(withTitle: "Paste")
    return alert
  }

  /// A paste from the clipboard (Edit › Paste, ⌘V, the terminal's menu): text that could run commands asks first, as the
  /// old engine's paste did (SwiftBackend.clipboardRequest), unless Settings approves unsafe pastes automatically.
  private func paste(_ text: String) {
    guard let alert = Self.pasteConfirmation(text, bracketed: state?.bracketedPaste ?? false,
                                             approves: TerminalRuntime.shared.autoApprovesUnsafePastes) else {
      return self.text(text)
    }
    guard let window = view?.window, window.attachedSheet == nil else { return }
    let (pane, route) = (self.pane, self.route)
    alert.beginSheetModal(for: window) { [weak self] response in
      SafetyHistory.shared.record(.paste, response == .alertSecondButtonReturn ? .allow : .deny)
      guard response == .alertSecondButtonReturn, let self, !self.closed, self.pane == pane, self.route == route else { return }
      self.text(text)
    }
  }

  /// A state the view has and has not drawn yet (drawing waits for the next frame, `draw`) is drawn before a read, so the
  /// read sees the newest state. A test's check reads the screen: had it read the previous frame, it would decide on a
  /// state the recording no longer holds at that step, and its replay (which delivers the states that came before the step
  /// together) could never decide the same (docs/replay.md, "A check reads what the app has").
  private func drawPending() {
    guard drawing != nil else { return }
    (drawing, drawn) = (nil, .now)
    show()
  }
  func readText(_ region: PointTag) -> String { drawPending(); return session.locked { String(decoding: session.surface.readText(region), as: UTF8.self) } }
  func readHistory() -> String { drawPending(); return session.locked { String(decoding: session.surface.readPrimaryText(), as: UTF8.self) } }
  func readSelection() -> String? { session.locked { session.surface.readSelection().map { String(decoding: $0, as: UTF8.self) } } }
  func cursorFaintTail() -> (column: UInt32, row: UInt32, faint: Bool) {
    let t = session.locked { session.surface.cursorFaintTail() }
    return (UInt32(t.x), UInt32(t.y), t.faint)
  }
  /// No tmux control session runs in the app any more: the helper reads its multiplexers.

  // MARK: pty commands

  private func reporting(_ mods: Mods) -> Bool { (state?.mouse.rawValue ?? 0) != 0 && !mods.contains(.shift) }

  /// The view's history from `top` (past its end: following the output again).
  private func scroll(_ top: Int64) {
    guard let state else { return }
    let at = UInt64(clamping: max(top, Int64(clamping: state.historyStart)))
    call(Api.Commands.PtyScroll.self, .init(object: object, top: at >= state.historyEnd ? nil : at))
  }

  /// The pointer's cell and pixel in the view (past the padding).
  private func cell() -> (column: UInt16, row: UInt16, x: Int32, y: Int32) {
    let s = session.locked { session.surface.size }
    let x = Int(pointer.x * scale) - s.padding.left, y = Int(pointer.y * scale) - s.padding.top
    return (UInt16(clamping: max(0, x) / max(1, s.cell.width)), UInt16(clamping: max(0, y) / max(1, s.cell.height)), Int32(clamping: x), Int32(clamping: y))
  }

  /// `action`: 0 press, 1 motion, 2 release; at the pointer's cell.
  private func mouse(_ action: UInt16, _ button: Api.PtyButton?, _ mods: Mods) {
    let at = cell()
    call(Api.Commands.PtyMouse.self, .init(object: object, action: Api.PtyAction(rawValue: action), button: button, mods: Self.mods(mods),
                                            column: at.column, row: at.row, x: at.x, y: at.y))
  }

  static func mods(_ m: Mods) -> Api.PtyMods { MobileDrawing.mods(m) }

  static func button(_ b: MouseEvent.Button) -> Api.PtyButton? {
    let order: [MouseEvent.Button] = [.left, .middle, .right, .four, .five, .six, .seven, .eight, .nine]
    return order.firstIndex(of: b).map { Api.PtyButton(rawValue: UInt16($0)) }
  }

  /// A key as pty.key names it (pty_key: pty_named's order, F keys, the keypad), else its unshifted character.
  static func key(_ key: TerminalKey) -> Api.PtyKey? {
    MobileDrawing.key(key.keycode, text: key.text ?? "", unshifted: key.unshifted)
  }

  /// The viewer's colors, cell size and keyboard, as the app's config has them.
  static func settings(_ config: Config, object: UInt32, cell: (width: Int, height: Int)) -> Api.PtySettingsParams {
    let rgb = { (c: RGB) in Api.PtyRgb(red: c.r, green: c.g, blue: c.b) }
    let alt: UInt16 = switch config.optionAsAlt ?? .false { case .false: 0; case .true: 1; case .left: 2; case .right: 3 }
    let cursor: Api.PtyRgb? = if case .color(let color)? = config.cursorColor { rgb(color) } else { nil }
    return Api.PtySettingsParams(object: object, foreground: rgb(config.foreground), background: rgb(config.background), cursor: cursor,
                                 palette: config.palette.map(rgb), dark: NSApp?.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua,
                                 images: config.imageStorageLimitBytes > 0, macos: true, alt: Api.PtyAlt(rawValue: alt),
                                 cellWidth: UInt16(clamping: cell.width), cellHeight: UInt16(clamping: cell.height),
                                 scrollbackLimits: .init(bytes: config.scrollbackLimitBytes.map { UInt64(clamping: $0) },
                                                        lines: config.scrollbackLimitLines.map { UInt64(clamping: $0) }),
                                 checksumEnabled: config.checksumReports, imageStorageLimit: UInt64(clamping: config.imageStorageLimitBytes))
  }

  // MARK: drawing


}

/// What the drawn terminal asks of the app: a copy goes to the pasteboard; nothing else reaches a program from here.
private final class PaneHost: SurfaceHost {
  weak var view: TerminalView?
  /// Whether the pane's history is in this terminal's scrollback (PaneBackend.local): then its scrollbar is the view's.
  let local: OSAllocatedUnfairLock<Bool>
  init(view: TerminalView, local: OSAllocatedUnfairLock<Bool>) { (self.view, self.local) = (view, local) }
  func perform(_ action: SurfaceAction) -> Bool {
    let event: TerminalEvent
    switch action {
    case .scrollbar(let s):
      guard local.withLock({ $0 }) else { return false }
      event = .scrollbar(TerminalScrollState(total: UInt64(s.total), offset: UInt64(s.offset), visible: UInt64(s.len)))
    case .startSearch(let needle): event = .startSearch(String(decoding: needle, as: UTF8.self))
    case .endSearch: event = .endSearch
    case .searchTotal(let count): event = .searchTotal(count)
    case .searchSelected(let index): event = .searchSelected(index)
    // As a local terminal's (SwiftTerminal): a link under the pointer and its shape, and a bell.
    case .ringBell: event = .bell
    case .mouseShape(let shape): event = .mouseShape(shape.name)
    case .mouseOverLink(let url): event = .linkHover(url.isEmpty ? nil : String(decoding: url, as: UTF8.self))
    default: return false
    }
    view?.handle(event)
    return true
  }
  func setClipboard(_ location: SurfaceMessage.Clipboard, _ contents: [ClipboardContent], confirm: Bool) {
    guard let content = contents.first(where: { $0.mime == Array("text/plain".utf8) }) else { return }
    TerminalClipboard.write(String(decoding: content.data, as: UTF8.self))
  }
  func clipboardRequest(_ location: SurfaceMessage.Clipboard, _ request: ClipboardRequest, mimes: [[UInt8]], list: Bool) -> ClipboardReadResult {
    .unsupported
  }
  func open(_ kind: SurfaceAction.OpenKind, _ url: [UInt8]) throws { throw CocoaError(.featureUnsupported) }
  func exists(_ path: [UInt8]) -> Bool { false }
}
