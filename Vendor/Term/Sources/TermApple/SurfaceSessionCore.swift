import CoreText
import Dispatch
import Foundation
import Term
#if canImport(Metal)
import Metal
#endif

/// The renderer work shared by native PTY and remote-feed sessions. Callers retain their surface, transport and
/// renderer lifetimes; surface access stays under their recursive lock, with the draw lock taken first whenever
/// fonts or render state change. None of these operations dispatches work or calls a transport outside that lock.
public enum SurfaceSessionCore {
    /// A different shaping option needs new caches just as a different font does. Keep this decision beside the
    /// renderer construction so both native sessions apply every configured font feature.
    public static func needsRendererRebuild(from old: Config, to next: Config) -> Bool {
        next.fontFamily != old.fontFamily || next.fontSize != old.fontSize || next.paddingX != old.paddingX
            || next.paddingY != old.paddingY || next.adjustCellHeight != old.adjustCellHeight
            || next.fontFeatures != old.fontFeatures
    }

    public static func cells(_ config: Config, _ scale: Double) throws -> CellRenderer {
        let fonts = try FontCollection(families: config.fontFamily, points: config.fontSize, dpi: Int(72 * scale))
        let primary = fonts.face(fonts.faces[0][0].entry)
        return CellRenderer(fonts, metrics: CellMetrics(Face(primary, pixels: CTFontGetSize(primary)).metrics, cellHeight: config.adjustCellHeight),
                            features: config.fontFeatures.map { ($0.tag, $0.value) })
    }

    public static func cell(_ cells: CellRenderer) -> (width: Int, height: Int) {
        (Int(cells.metrics.cellWidth), Int(cells.metrics.cellHeight))
    }

    /// window-padding-x/-y in pixels (Ghostty's scaledPadding).
    public static func padding(_ config: Config, _ scale: Double) -> (top: Int, bottom: Int, right: Int, left: Int) {
        let px = { (points: Int) in RenderSize.pixels(points: points, dpi: Float(72 * scale)) }
        return (px(config.paddingY.0), px(config.paddingY.1), px(config.paddingX.1), px(config.paddingX.0))
    }
}

/// The terminal part of a frame, before shaping runs without the surface lock. Both native renderers refresh search
/// on the same clock and apply its highlights before copying rows. Scheduling remains with the host: one wakeup is
/// outstanding at a time, and it calls `searchRefreshFired` under the surface lock before requesting another frame.
public struct SurfaceSnapshotCoordinator {
    private var searchThrottle = SearchRefreshThrottle()
    private var searchRefreshScheduled = false

    public init() {}

    public struct Snapshot {
        public let preedit: [(cp: UInt32, wide: Bool)]?
        public let size: RenderSize
        public let scrollbar: Scrollbar
        /// Nanoseconds from the supplied frame time, or nil when no wakeup needs scheduling.
        public let searchRefreshDelay: UInt64?
    }

    public mutating func capture(_ surface: Surface, cells: inout CellRenderer, look: DrawConfig, blinkVisible: Bool,
                                 state: inout RenderState, now: UInt64) -> Snapshot {
        state.update(surface.terminal)
        if searchThrottle.frame(at: now, changed: state.dirty != .false) { surface.searchRefresh() }
        var delay: UInt64?
        if let due = searchThrottle.due, !searchRefreshScheduled {
            searchRefreshScheduled = true
            delay = due &- min(due, now)
        }
        if state.highlight(surface.searchHighlights) { surface.searchHighlightsApplied() }
        cells.snapshot(surface.terminal, look, focused: surface.focused, blinkVisible: blinkVisible, preedit: surface.preedit,
                       links: surface.drawLinks(), state: &state)
        return Snapshot(preedit: surface.preedit, size: surface.size, scrollbar: surface.terminal.scrollbar, searchRefreshDelay: delay)
    }

    public mutating func searchRefreshFired() { searchRefreshScheduled = false }
}

#if canImport(Metal)
/// Shared Metal terminal session core used by both macOS (`Session`) and iOS (`TerminalSession`).
/// Owns the `Surface`, `MetalRenderer`, `CellRenderer`, `Config`, backing `scale`, `DrawConfig`, `RenderState`,
/// `SurfaceSnapshotCoordinator`, Display P3 theme color cache, surface/draw locks (with optional demand handoff for
/// output-heavy remote feeds), and hidden GPU resource retention (`HiddenResources`).
///
/// Lock order: `drawLock` is always taken before `lock` (via `exclusive`, or `withDrawLock` then `locked`/`demanded`).
/// Platform adapters own only their presentation target (`IOSurface` swapchain + `Frames` on macOS, `CAMetalLayer` +
/// `TerminalFrames` on iOS) and host event/transport integration.
public final class MetalSurfaceSession: @unchecked Sendable {
    public struct PreparedFrame {
        public let contents: Contents
        public let uniforms: FrameUniforms
    }

    public let surface: Surface
    public let metal: MetalRenderer
    public var device: MTLDevice { metal.device }
    public private(set) var cells: CellRenderer
    public private(set) var config: Config
    public private(set) var scale: Double
    public private(set) var look = DrawConfig()
    /// What changed since the last frame (the renderer rebuilds only that; guarded by `drawLock`).
    public var state = RenderState()
    /// The theme's Display P3 colors for the renderer, rebuilt when the config's change (guarded by `drawLock`).
    private var wide: WideColors?
    /// Copies the helper-fed render cache before shaping, under `lock` + `drawLock`.
    private var snapshotCoordinator = SurfaceSnapshotCoordinator()

    private let lock = NSRecursiveLock()
    private let drawLock = NSLock()
    private let turn = NSCondition()
    private var demand = 0
    private var handoff = 0

    /// Requests a new frame when asynchronous search refreshes fire. Set once during host initialization.
    public var onRequestFrame: (@Sendable () -> Void)?
    /// Releases host-owned GPU targets alongside `metal.releaseResources()`; when `nil`, releases `metal` directly.
    public var onReleaseResources: ((HiddenResources.Policy) -> Void)?

    /// Hidden GPU resource retention (Ghostty's release-on-hide + memory pressure). Lazy so creation stays deferred
    /// until the host sets visibility or inspects retention state.
    public private(set) lazy var hiddenResources = HiddenResources { [weak self] policy in
        guard let self else { return }
        if let onReleaseResources = self.onReleaseResources {
            onReleaseResources(policy)
        } else {
            self.metal.releaseResources()
        }
    }

    /// GPU memory the renderer holds between frames.
    public var rendererBytes: Int { metal.heldBytes }

    /// Cell dimensions in pixels from the active `CellRenderer` (guarded by `drawLock`).
    public var cellSize: (width: Int, height: Int) { SurfaceSessionCore.cell(cells) }

    /// Search highlights copied into `state` by the latest snapshot (caller must hold `drawLock` + `lock`).
    public var searchHighlights: [[(x: ClosedRange<Int>, selected: Bool)]] { state.highlights }

    public init(
        device: MTLDevice,
        config: Config,
        scale: Double,
        hostname: [UInt8] = [],
        blocks: PageBlocks = SharedPageBlocks.shared,
        kittyImageStorageLimit: Int? = nil
    ) throws {
        metal = try MetalRenderer(device: device)
        let scale = RenderSize.contentScale(scale)
        (self.config, self.scale) = (config, scale)
        cells = try SurfaceSessionCore.cells(config, scale)
        var size = RenderSize(screen: (800, 600), cell: SurfaceSessionCore.cell(cells))
        size.pad(SurfaceSessionCore.padding(config, scale), .off)
        var o = TerminalOptions(cols: size.grid.cols, rows: size.grid.rows)
        (o.blocks, o.kitty, o.maxScrollbackBytes, o.maxScrollbackLines, o.kittyImageStorageLimit) =
            (blocks, .appleInline, config.scrollbackLimitBytes, config.scrollbackLimitLines,
             kittyImageStorageLimit ?? config.imageStorageLimitBytes)
        (o.cursorStyle, o.cursorBlink) = (config.cursorStyle, config.cursorBlink)
        var options = HandlerOptions()
        (options.hostname, options.version, options.checksumReports) = (hostname, ghosttyVersion, config.checksumReports)
        surface = Surface(terminal: Terminal(o), options: options, size: size,
                          now: { DispatchTime.now().uptimeNanoseconds },
                          entropy: { n in (0..<n).map { _ in UInt8.random(in: .min ... .max) } })
        surface.setContentScale(x: scale, y: scale)
    }

    // MARK: Locking

    public func locked<T>(_ body: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    public func withDrawLock<T>(_ body: () throws -> T) rethrows -> T {
        drawLock.lock()
        defer { drawLock.unlock() }
        return try body()
    }

    /// `locked` for changes frames read outside the terminal too (`drawLock` first, like a frame).
    public func exclusive<T>(_ body: () throws -> T) rethrows -> T {
        drawLock.lock()
        defer { drawLock.unlock() }
        return try locked(body)
    }

    /// Acquires `lock` with priority over background producers calling `yieldToDemand()` (Ghostty's `lockDemand`).
    public func demanded<T>(_ body: () throws -> T) rethrows -> T {
        turn.lock(); demand += 1; turn.unlock()
        lock.lock()
        turn.lock(); demand -= 1; turn.unlock()
        defer { lock.unlock(); turn.lock(); handoff += 1; turn.broadcast(); turn.unlock() }
        return try body()
    }

    /// Yields briefly at an output batch boundary when a frame is waiting in `demanded(_:)`.
    public func yieldToDemand() {
        turn.lock()
        defer { turn.unlock() }
        let (generation, deadline) = (handoff, Date(timeIntervalSinceNow: 0.001))
        while demand > 0, handoff == generation, turn.wait(until: deadline) {}
    }

    // MARK: Lifecycle & configuration

    /// Drains pending stream replies, host messages, and scrollbar updates. Caller must hold `lock`.
    public func drainMessages(reply: ([UInt8]) -> Void = { _ in }) {
        for _ in 0..<2 {   // handling messages can queue replies again
            surface.drain(reply: reply, event: { _ in })
            surface.takeMessages(surface.handle)
        }
        surface.reportScrollbar()
    }

    /// Marks the entire viewport dirty so the next frame redraws every row.
    public func markDirty() {
        exclusive { state.dirty = .full }
    }

    /// Updates surface occlusion, marks the viewport dirty when shown, and transitions `hiddenResources`.
    /// Returns `true` when becoming visible after GPU resources were previously released.
    @discardableResult
    public func setVisible(_ visible: Bool, release: HiddenResources.Policy = .afterRetention) -> Bool {
        exclusive {
            surface.occlusion(visible)
            if visible { state.dirty = .full }
        }
        if visible {
            return hiddenResources.show()
        } else {
            hiddenResources.hide(release)
            return false
        }
    }

    /// Updates the backing scale, rebuilds fonts/padding/render state, and runs `onScaleChanged` under `exclusive`.
    /// Returns `true` when the normalized scale changed.
    @discardableResult
    public func setScale(_ scale: Double, onScaleChanged: (Double) -> Void = { _ in }) -> Bool {
        let scale = RenderSize.contentScale(scale)
        guard scale != self.scale else { return false }
        exclusive {
            self.scale = scale
            surface.setContentScale(x: scale, y: scale)
            onScaleChanged(scale)
            rebuild()
        }
        return true
    }

    /// Applies a new `Config`, rebuilding fonts and padding only when shaping inputs changed.
    public func configure(_ next: Config, customize: (inout DrawConfig, Config) -> Void = { _, _ in }) {
        exclusive {
            let fonts = SurfaceSessionCore.needsRendererRebuild(from: config, to: next)
            config = next
            if fonts { rebuild() }
            applyConfig(customize: customize)
        }
    }

    /// Applies `config`'s colors, bindings, clipboard policy, cursor defaults, and graphics limits to `look` and
    /// `surface`, invokes `customize`, and marks the frame dirty. Caller must hold `drawLock` and `lock` (or call
    /// during single-threaded initialization).
    public func applyConfig(customize: (inout DrawConfig, Config) -> Void = { _, _ in }) {
        let c = config
        (look.selectionBackground, look.selectionForeground, look.cursorColor, look.cursorText) =
            (c.selectionBackground, c.selectionForeground, c.cursorColor, c.cursorText)
        look.backgroundOpacity = c.backgroundOpacity
        surface.config.optionAsAlt = OptionAsAlt(rawValue: (c.optionAsAlt ?? .false).rawValue) ?? .false
        // The keybinds after `keybind = clear` (Ghostty's default bindings are not ported: Dispatch clears them).
        surface.config.bindings = Bindings(c.keybinds)
        surface.config.clipboardRead = HandlerOptions.ClipboardAccess(rawValue: c.clipboardRead.rawValue) ?? .ask
        surface.stream.handler.options.clipboardWrite = HandlerOptions.ClipboardAccess(rawValue: c.clipboardWrite.rawValue) ?? .ask
        surface.terminal.setKittyGraphicsLimit(c.imageStorageLimitBytes)
        surface.terminal.changeCursorDefaults(style: c.cursorStyle, blink: c.cursorBlink)
        let cursor: RGB? = if case .color(let rgb)? = c.cursorColor { rgb } else { nil }
        surface.terminal.changeDefaults(foreground: c.foreground, background: c.background, cursor: cursor, palette: c.palette)
        customize(&look, c)
        state.dirty = .full
    }

    /// Renderer rebuilds so far: a host holding a previous snapshot (synchronized output) takes a new one after a rebuild.
    public private(set) var rebuilds = 0

    /// Fonts at `config`'s size and `scale`, padding in pixels, invalidated GPU atlas textures, and a clean render state.
    /// Caller must hold `drawLock` and `lock`.
    public func rebuild() {
        guard let next = try? SurfaceSessionCore.cells(config, scale) else { return }
        cells = next
        rebuilds &+= 1
        metal.invalidateTextures()
        surface.setCell(SurfaceSessionCore.cell(cells), padding: SurfaceSessionCore.padding(config, scale))
        state = RenderState()
    }

    // MARK: Frame snapshot, shaping & draw

    /// Captures the terminal part of a frame and schedules any throttled search refresh wakeup.
    /// Caller must hold `drawLock` and `lock`.
    public func captureSnapshot(
        blinkVisible: Bool,
        now: UInt64 = DispatchTime.now().uptimeNanoseconds,
        updateKittyImages: Bool = false
    ) -> SurfaceSnapshotCoordinator.Snapshot {
        let snapshot = snapshotCoordinator.capture(surface, cells: &cells, look: look, blinkVisible: blinkVisible,
                                                   state: &state, now: now)
        scheduleSearchRefresh(snapshot.searchRefreshDelay)
        if updateKittyImages {
            metal.images.update(surface.terminal, cell: SurfaceSessionCore.cell(cells))
        }
        return snapshot
    }

    /// Shapes dirty rows from `snapshot`, clears `state.dirty` (unless `keepDirty`: the frame redraws held cells and
    /// the next snapshot still owes what changed meanwhile), and builds `FrameUniforms`.
    /// Caller must hold `drawLock` (without holding `lock`, so output parsing continues concurrently).
    public func prepareFrame(from snapshot: SurfaceSnapshotCoordinator.Snapshot, keepDirty: Bool = false) -> PreparedFrame {
        let contents = cells.contents(preedit: snapshot.preedit, state: &state)
        if !keepDirty { state.dirty = .false }
        var uniforms = FrameUniforms(size: snapshot.size, cell: SurfaceSessionCore.cell(cells),
                                     cols: contents.cols, rows: contents.rows, background: contents.background,
                                     opacity: look.backgroundOpacity, block: contents.block)
        uniforms.minContrast = Float(config.minimumContrast)
        return PreparedFrame(contents: contents, uniforms: uniforms)
    }

    /// Encodes a prepared frame into `target`. Caller must hold `drawLock`.
    public func draw(
        _ frame: PreparedFrame,
        into target: MTLTexture,
        useDisplayP3: Bool = false,
        completed: (() -> Void)? = nil
    ) -> MTLCommandBuffer? {
        let activeWide: WideColors?
        if useDisplayP3 {
            if config.displayP3 != wide?.theme { wide = config.displayP3.isEmpty ? nil : WideColors(config.displayP3) }
            activeWide = wide
        } else {
            activeWide = nil
        }
        return metal.draw(frame.contents, frame.uniforms, gray: cells.gray, color: cells.color, into: target,
                          glow: config.glow ? Glow() : nil, wide: activeWide, completed: completed)
    }

    /// Shapes and encodes `snapshot` directly into `target`. Caller must hold `drawLock`.
    public func draw(
        _ snapshot: SurfaceSnapshotCoordinator.Snapshot,
        into target: MTLTexture,
        useDisplayP3: Bool = false,
        keepDirty: Bool = false,
        completed: (() -> Void)? = nil
    ) -> MTLCommandBuffer? {
        draw(prepareFrame(from: snapshot, keepDirty: keepDirty), into: target, useDisplayP3: useDisplayP3, completed: completed)
    }

    /// Called under `lock`; the wakeup clears its claim under the same lock before requesting another frame.
    private func scheduleSearchRefresh(_ delay: UInt64?) {
        guard let delay else { return }
        DispatchQueue.global(qos: .userInteractive).asyncAfter(deadline: .now() + .nanoseconds(Int(delay))) { [weak self] in
            guard let self else { return }
            self.locked { self.snapshotCoordinator.searchRefreshFired() }
            self.onRequestFrame?()
        }
    }
}
#endif
