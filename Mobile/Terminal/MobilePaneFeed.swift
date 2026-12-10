import DispatchLink
import DispatchWire
import Foundation
import os
import Synchronization
@preconcurrency import Term

/// One helper pane. The phone draws whole values; the helper owns parsing, history and input encoding.
final class MobilePaneFeed: TerminalFeed, Sendable {
    let route: UInt64
    let terminal: UInt64
    private let pane: UInt16
    private struct State {
        var object: AppHelper.Objects.Key?
        /// Its pty.open succeeded: the close the helper is owed (none for a refused open: it refuses closing an object
        /// this client does not own).
        var opened = Opened()
        var generation = UUID()
        var version: UInt64?
        var value: Api.PtyState?
        var top: UInt64?
        var events: AsyncStream<TerminalFeedEvent>.Continuation?
        /// The last command queued, until it went out: the next one goes then.
        var sent: Task<Void, Never>?
        var settings = Api.PtySettingsParams(images: false, macos: true)
        var images: [Api.PtyImage] = []
        var imageRead: Task<Void, Never>?
    }
    private final class Opened: Sendable { let value = Atomic(false) }
    private let state = Mutex(State())
    private let imageBlobs = PtyImageBlobs()
    /// Told after each new state it hands on (a plain shell's tab dates its output by it).
    private let changed: @Sendable () -> Void
    /// Its program's clipboard writes reach the phone's pasteboard: only a plain SSH shell's, a program the user started
    /// in a shell they opened (`TerminalConfiguration.clipboardWrite`).
    let clipboardWrite: Bool

    init(route: UInt64, terminal: UInt64, clipboardWrite: Bool = false, changed: @escaping @Sendable () -> Void = {}) {
        guard let pane = UInt16(exactly: terminal) else { preconditionFailure("A helper pane id must fit the protocol's u16") }
        self.route = route; self.terminal = terminal; self.pane = pane; self.clipboardWrite = clipboardWrite; self.changed = changed
    }
    deinit { detach() }

    func attach(_ size: TerminalFeedSize) -> AsyncStream<TerminalFeedEvent> { attach(size, hidden: false) }

    /// `hidden`: only a chat holds it (no view shows it): opened with no grid, hidden at once (`mux.show(false)`: the
    /// helper paces a pane nobody shows) and sent no size, which the first view sends (`resize`).
    func attach(_ size: TerminalFeedSize, hidden: Bool) -> AsyncStream<TerminalFeedEvent> {
        detach()
        let (events, more) = AsyncStream<TerminalFeedEvent>.makeStream(bufferingPolicy: .bufferingNewest(2))
        let generation = UUID()
        let object = AppHelper.objects.open(route: route) { [weak self] _, notify in self?.receive(notify, generation: generation) }
        let opened = Opened()
        state.withLock { state in
            state.object = object
            state.opened = opened
            state.settings.object = object.id
            state.generation = generation
            state.events = more
            state.version = nil
            state.value = nil
            state.top = nil
            state.images = []
        }
        let (route, pane) = (route, pane)
        // Opened at the cells the phone shows, as the Mac's pane is (a multiplexer that sizes a pane by its client attaches it there first).
        let grid = hidden ? nil : Api.PtyGrid(columns: size.columns, rows: size.rows)
        // A refused open leaves the table here, so detach sends no close for it (as Mux's open).
        send(key: object) { epoch, _ in
            do { _ = try await AppHelper.call(Api.Commands.PtyOpen.self, .init(object: object.id, pane: pane, grid: grid), route: route, epoch: epoch) }
            catch { AppHelper.objects.close(object); throw error }
            opened.value.store(true, ordering: .relaxed)
        }
        if hidden { show(false) }
        settings(size)
        if !hidden { resize(size) }
        return events
    }

    func detach() {
        let previous = state.withLock { state -> (AppHelper.Objects.Key?, AsyncStream<TerminalFeedEvent>.Continuation?, Opened) in
            state.imageRead?.cancel(); state.imageRead = nil
            state.images = []
            defer { state.object = nil; state.events = nil; state.generation = UUID() }
            return (state.object, state.events, state.opened)
        }
        previous.1?.finish()
        if let view = previous.0 { let blobs = imageBlobs; Task { await blobs.clear(view: view) } }
        if let object = previous.0, AppHelper.objects.close(object) != nil {
            // After the open before it, so what it is owed does not depend on how soon a refusal came (as the Mac's pane).
            let (route, opened) = (route, previous.2)
            send(key: object, closing: true) { epoch, _ in
                guard opened.value.load(ordering: .relaxed) else { return }
                try await AppHelper.shared.send(Api.Commands.PtyClose.self, .init(object: object.id), route: route, epoch: epoch, closing: object)
            }
        }
    }

    /// All commands retain the input order, including close and a later reattach. Failed input is never retried.
    private func command<C: Api.Call & SendableMetatype>(_ type: C.Type, _ params: C.Params, key: AppHelper.Objects.Key? = nil) where C.Params: Sendable, C.Result: Sendable {
        let route = route
        send(key: key) { epoch, out in _ = try await AppHelper.call(type, params, route: route, epoch: epoch, numbered: { _ in out() }) }
    }

    /// In order, each once the one before it went out (spec: keystrokes are a strict-order stream; waiting for each reply
    /// cost a round trip per key): `work` calls `out` once its call went out; one that never does (pty.open, the close, a
    /// show) is waited for whole. As the Mac's pane (Pane.swift `send`).
    private func send(key: AppHelper.Objects.Key? = nil, closing: Bool = false,
                      work: @escaping @Sendable (_ epoch: UInt64, _ out: @escaping @Sendable () -> Void) async throws -> Void) {
        guard let key = key ?? state.withLock({ $0.object }) else { return }
        let admitted: Bool
        do { admitted = try AppReplay.request() }
        catch {
            let events = state.withLock { $0.events }
            events?.yield(.failed(error.localizedDescription)); events?.finish()
            return
        }
        state.withLock { state in
            guard closing || state.object == key else { AppReplay.complete(admitted); return }
            let previous = state.sent, events = state.events, generation = state.generation
            let (went, out) = AsyncStream<Void>.makeStream()
            state.sent = Task { for await _ in went {} }
            Task { [weak self] in
                defer { out.finish(); AppReplay.complete(admitted) }
                await previous?.value
                guard closing || self?.state.withLock({ $0.generation == generation }) == true else { return }
                do { try await work(key.epoch) { out.finish() } }
                catch {
                    events?.yield(.failed(error.localizedDescription)); events?.finish()
                    if self?.state.withLock({ $0.generation == generation }) == true { self?.detach() }
                }
            }
        }
    }

    private func receive(_ notify: Api.Notify?, generation: UUID) {
        let value = state.withLock { state -> (AsyncStream<TerminalFeedEvent>.Continuation, Api.PtyState?, Bool, Int32?)? in
            guard state.generation == generation, let events = state.events else { return nil }
            if notify == nil { events.yield(.failed("The helper ended.")); events.finish(); return nil }
            guard case .pty(.state(let update))? = notify else { return nil }
            if let version = state.version, update.version <= version { return nil }
            // A state no view can draw (`MobileDrawing.admits`) is dropped whole.
            if let value = update.state, !MobileDrawing.admits(value) { return nil }
            let first = state.version == nil
            (state.version, state.value, state.top) = (update.version, update.state, update.state?.top)
            return (events, update.state, first, update.status)
        }
        if let (events, value, first, status) = value {
            // Its terminal ended: how its program did, when the helper knows.
            guard let value else { events.yield(.exited(status)); events.finish(); return }
            events.yield(.state(value))
            loadImages(value.images, generation: generation)
            if first { events.yield(.attached) }
            changed()
        }
        // A program's clipboard write (OSC 52), as the helper heard it: on to the presence, which writes the pasteboard
        // only for a feed that may.
        if clipboardWrite, case .pty(.event(let event))? = notify, case .copy(let copy) = event.what,
           let text = copy.contents.first(where: { $0.mime == "text/plain" }),
           let events = state.withLock({ $0.generation == generation ? $0.events : nil }) {
            events.yield(.clipboard(Data(text.data)))
        }
        if case .pty(.event(let event))? = notify, case .paste = event.what,
           let object = state.withLock({ $0.generation == generation ? $0.object : nil }) {
            // Programs never read the phone's clipboard; an explicit paste is pty.paste.
            command(Api.Commands.PtyClipboard.self, .init(object: object.id, event: event.position, contents: nil), key: object)
        }
    }

    private func loadImages(_ images: [Api.PtyImage], generation: UUID) {
        state.withLock { state in
            guard state.generation == generation, state.images != images, let view = state.object else { return }
            state.images = images
            state.imageRead?.cancel()
            let (route, blobs) = (route, imageBlobs)
            let admitted: Bool
            do { admitted = try AppReplay.request() }
            catch { diagnostic("Image read was not admitted: \(String(describing: error))"); return }
            state.imageRead = Task { [weak self] in
                defer { AppReplay.complete(admitted) }
                do {
                    try await blobs.read(images, route: route, view: view) { [weak self] bytes in
                        self?.state.withLock { state in
                            guard state.generation == generation, state.object == view,
                                  let value = state.value, value.images == images else { return }
                            state.events?.yield(.imageState(value, bytes))
                        }
                    }
                } catch is CancellationError {} catch {
                    diagnostic("Image read failed: \(String(describing: error))")
                }
            }
        }
    }

    /// A checked input after earlier queued commands; following input waits until this one is answered.
    func sendConfirmed(_ bytes: Data) async throws {
        let (waiting, complete) = AsyncStream<Void>.makeStream()
        let pending = state.withLock { state -> (AppHelper.Objects.Key, Task<Void, Never>?)? in
            guard let object = state.object else { return nil }
            let previous = state.sent
            state.sent = Task {
                await previous?.value
                for await _ in waiting {}
            }
            return (object, previous)
        }
        defer { complete.finish() }
        guard let (object, previous) = pending else { throw LinkError.lost }
        // Waiting for an earlier command is cancellable too; a cancelled operation sends no later input.
        let (ready, reached) = AsyncStream<Void>.makeStream()
        let preceding = Task { await previous?.value; reached.finish() }
        defer { preceding.cancel() }
        for await _ in ready {}
        try Task.checkCancellation()
        guard state.withLock({ $0.object == object }) else { throw LinkError.lost }
        _ = try await AppHelper.call(Api.Commands.PtySend.self, .init(object: object.id, bytes: Array(bytes)),
                                     route: route, epoch: object.epoch)
    }

    /// The helper's modes, not the drawing surface's (which receives whole state, never its ANSI modes).
    var typingState: (alternate: Bool, bracketed: Bool) {
        state.withLock { ($0.value?.flags.alt ?? false, $0.value?.bracketedPaste ?? false) }
    }

    func send(_ bytes: Data) {
        guard let object = state.withLock({ $0.object }) else { return }
        command(Api.Commands.PtySend.self, .init(object: object.id, bytes: Array(bytes)), key: object)
    }

    func key(_ key: TerminalInputKey) {
        guard let object = state.withLock({ $0.object }), let value = MobileDrawing.key(key.keycode, text: key.text, unshifted: key.unshifted) else { return }
        let mods = MobileDrawing.mods(key.mods), consumed = MobileDrawing.mods(key.mods.intersection(.shift))
        for action in [Api.PtyAction.press, .release] {
            command(Api.Commands.PtyKey.self, .init(object: object.id, key: value, action: action, mods: mods, consumed: consumed,
                                                   text: action == .press ? key.text : "", base: key.unshifted), key: object)
        }
    }

    /// Whether `text` pastes without asking: the surface's paste protection (Term's Surface.paste, Ghostty's defaults
    /// clipboard-paste-protection and clipboard-paste-bracketed-safe) on the pane's last state, since the helper's
    /// terminal, not the phone's surface, has the program's bracketed paste mode.
    func safe(_ text: String) -> Bool { Self.safe(Array(text.utf8), bracketed: state.withLock { $0.value?.bracketedPaste ?? false }) }

    /// Surface.paste's rule: bracketed, only the end marker is unsafe; otherwise line breaks too.
    static func safe(_ data: [UInt8], bracketed: Bool) -> Bool {
        bracketed ? data.firstRange(of: Array("\u{1B}[201~".utf8)) == nil : Paste.isSafe(data)
    }

    func paste(_ text: String) {
        guard let object = state.withLock({ $0.object }) else { return }
        command(Api.Commands.PtyPaste.self, .init(object: object.id, text: text), key: object)
    }

    func resize(_ size: TerminalFeedSize) {
        guard state.withLock({ $0.object != nil }) else { return }
        command(Api.Commands.MuxResize.self, .init(node: pane, cols: UInt16(clamping: max(1, size.columns)), rows: UInt16(clamping: max(1, size.rows))))
        settings(size)
    }

    func configure(_ config: Config) {
        let rgb = { (c: RGB) in Api.PtyRgb(red: c.r, green: c.g, blue: c.b) }
        state.withLock { state in
            state.settings.foreground = rgb(config.foreground)
            state.settings.background = rgb(config.background)
            state.settings.cursor = if case .color(let color)? = config.cursorColor { rgb(color) } else { nil }
            state.settings.palette = config.palette.map(rgb)
            state.settings.images = config.imageStorageLimitBytes > 0
            state.settings.imageStorageLimit = UInt64(clamping: config.imageStorageLimitBytes)
            state.settings.checksumEnabled = config.checksumReports
            state.settings.dark = true
            state.settings.alt = .both
            state.settings.scrollbackLimits = .init(bytes: config.scrollbackLimitBytes.map { UInt64(clamping: $0) },
                                                   lines: config.scrollbackLimitLines.map { UInt64(clamping: $0) })
        }
        if let settings = state.withLock({ state in state.object.map { ($0, state.settings) } }) { command(Api.Commands.PtySettings.self, settings.1, key: settings.0) }
    }

    private func settings(_ size: TerminalFeedSize) {
        guard let settings = state.withLock({ state -> (AppHelper.Objects.Key, Api.PtySettingsParams)? in
            guard let object = state.object else { return nil }
            state.settings.object = object.id
            state.settings.cellWidth = UInt16(clamping: size.cellWidth)
            state.settings.cellHeight = UInt16(clamping: size.cellHeight)
            return (object, state.settings)
        }) else { return }
        command(Api.Commands.PtySettings.self, settings.1, key: settings.0)
    }

    /// History gestures name an absolute row. Program wheel gestures need the helper's wheel command.
    func scroll(_ request: TerminalScrollRequest) async -> TerminalScrollResult {
        guard let params = state.withLock({ state -> (AppHelper.Objects.Key, Api.PtyScrollParams)? in
            guard let object = state.object, let value = state.value else { return nil }
            // A gesture's rows, bounded: the sums below never overflow.
            let (product, over) = Int64(clamping: request.lines).multipliedReportingOverflow(by: request.page ? Int64(value.rows) : 1)
            let delta = over ? (request.lines < 0 ? -(1 << 40) : 1 << 40) : min(max(product, -(1 << 40)), 1 << 40)
            let top = max(Int64(clamping: value.historyStart), Int64(clamping: state.top ?? value.historyEnd) - Int64(delta))
            state.top = UInt64(top) >= value.historyEnd ? nil : UInt64(top)
            return (object, .init(object: object.id, top: state.top))
        }) else { return .failed }
        command(Api.Commands.PtyScroll.self, params.1, key: params.0)
        return .server
    }

    func show(_ shown: Bool) {
        let route = self.route, pane = self.pane
        send { epoch, _ in try await AppHelper.shared.show(pane, shown, route: route, epoch: epoch) }
    }

    func focus(_ focused: Bool) { command(Api.Commands.MuxFocus.self, .init(pane: focused ? pane : nil)) }

    func click(column: Int, row: Int, x: Int, y: Int) {
        guard let object = state.withLock({ $0.object }) else { return }
        for action in [Api.PtyAction.press, .release] {
            command(Api.Commands.PtyMouse.self, .init(object: object.id, action: action, button: .left,
                column: UInt16(clamping: column), row: UInt16(clamping: row), x: Int32(clamping: x), y: Int32(clamping: y)), key: object)
        }
    }

    // to delete: terminals.publish. The helper already has the parsed screen used for chat verification.
    func publish(_ screen: TerminalScreen) {}
}
