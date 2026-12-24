// A terminal session for a host's view, like Ghostty's embedded surface (its renderer thread): the
// host feeds the surface what its process printed (a helper's pane state, a restored history); frames
// are drawn with Metal into IOSurfaces that `layer` shows, on the session's render thread, paced by the
// display (Frames); the main queue only gets the host's work (messages from the program, the
// scrollbar, the cursor blink) and the synchronous frame a resize asks for. The
// surface is used under `lock` from all of them (Ghostty's renderer mutex), recursively on the main
// queue (the host's callbacks come back into the surface); what frames read besides the terminal
// (fonts, GPU state, draw options) under `drawLock` (Ghostty's draw mutex), always taken first.
// Hosts call the surface inside `locked` and `pump()` after it.
#if canImport(AppKit)
import AppKit
import CoreVideo
import IOSurface
import Metal
import QuartzCore
import Term

/// This module was compiled optimized (hosts check their build, like Term.optimized).
@_spi(Test) public let optimized = !_isDebugAssertConfiguration()

public final class Session {
    public enum Failure: Error { case noMetalDevice }
    private let core: MetalSurfaceSession
    public var surface: Surface { core.surface }
    /// What the host's view shows (see host(in:)).
    public var layer: CALayer { surfaceLayer }
    let surfaceLayer = SurfaceLayer()
    /// Whether the window may treat the terminal as covering what is behind it (no translucent background).
    @_spi(Test) public var layerIsOpaque: Bool { surfaceLayer.isOpaque }
    /// The GPU the frames are drawn on (tests draw into their own textures).
    public var device: MTLDevice { core.device }
    /// Frames of output alone (a program printing, a spinner) at most this many a second; 0: the display's rate.
    /// Input and what follows it within `FrameDemand.inputWindow` always draw at the next refresh (main queue).
    public var outputFramesPerSecond = 0 {
        didSet { if outputFramesPerSecond != oldValue { frames?.pace(outputFramesPerSecond) } }
    }
    /// The scrollbar the last frame saw (drawLock).
    var scrollbar: Scrollbar?
    /// Ghostty's cursor blink (renderer Thread): 600 ms phases while focused.
    var blinkVisible = true
    var blinkTimer: DispatchSourceTimer?
    /// Ghostty's kitty animation clock (its start) and the wakeup for the next due frame (drawLock).
    let clock = DispatchTime.now().uptimeNanoseconds
    var animation: DispatchSourceTimer?
    private(set) var frames: Frames?
    /// The view the frames are paced for (host(in:)); relink() makes its display link again.
    private weak var hosted: NSView?
    /// Display links made again (relink).
    @_spi(Test) public private(set) var relinks = 0
    /// Ghostty's swap chain targets: IOSurface textures the layer shows, used in turn (drawLock);
    /// frames drawn, and the newest one shown (under `shownLock`).
    var targets: [(surface: IOSurfaceRef, texture: MTLTexture)?] = [nil, nil, nil], nextTarget = 0, drawn = 0
    let shownLock = NSLock()
    var shown = 0
    /// A hidden session's GPU memory (targets, buffers, atlas textures) is given back after a retention or on memory
    /// pressure (HiddenResources); `released`: it is (drawLock), no frame is drawn until shown again.
    @_spi(Test) public var hiddenResources: HiddenResources { core.hiddenResources }
    var released = false
    /// Synchronized output (DEC mode 2026): while the program holds a frame, frames redraw the last complete snapshot,
    /// taken at this geometry (grid, screen, renderer rebuild); the hold expires a second after it began (`lock`).
    private var snapshotGeometry: (grid: (cols: Int, rows: Int), screen: (width: Int, height: Int), rebuilds: Int)?
    private var syncHold: (id: UInt64, deadline: DispatchTime)?
    private var syncCheckPending = false

    /// `scale`: the view's backing scale. The size is Ghostty's initial 800x600 pixels until the
    /// host sets it. `blocks`: where its pages come from and go (the process's shared ones: a
    /// closed terminal warms the next). `machine`: what it reads of the machine (OSC 7 accepts
    /// file URLs for its name).
    public init(config: Config, scale: Double, machine: Launch.Machine, blocks: PageBlocks = SharedPageBlocks.shared) throws {
        guard let device = MTLCreateSystemDefaultDevice() else { throw Failure.noMetalDevice }
        core = try MetalSurfaceSession(device: device, config: config, scale: scale,
                                       hostname: Array(machine.host.utf8), blocks: blocks)
        (surfaceLayer.contentsScale, surfaceLayer.isOpaque) = (core.scale, true)
        surfaceLayer.onDisplay = { [weak self] in self?.present(sync: true) }
        core.onRequestFrame = { [weak self] in self?.frames?.request() }
        core.onReleaseResources = { [weak self] policy in
            // A covered window can be revealed before the app hears it: it keeps showing its last frame meanwhile.
            self?.releaseResources(keepingShownFrame: policy == .onMemoryPressure)
        }
        core.applyConfig { _, config in
            // A translucent background needs a layer the window composites rather than one it treats as covering.
            surfaceLayer.isOpaque = config.backgroundOpacity >= 1
        }
    }

    /// Shows the frames in `view` (main queue), like Ghostty's Metal init: a layer-hosting view (the
    /// layer set before wantsLayer), clipped, with frames paced by the display the view is on.
    public func host(in view: NSView) {
        view.layer = surfaceLayer
        view.wantsLayer = true
        view.clipsToBounds = true
        frames?.stop()
        frames = Frames(view) { [weak self] in self?.present(sync: false) }
        if outputFramesPerSecond > 0 { frames?.pace(outputFramesPerSecond) }
        hosted = view
    }

    /// The view's display changed or woke, or it joined a window again (main queue): the frames get a
    /// display link from the view again, then a whole frame. The old link can stay silent after its
    /// display went away, and AppKit invalidates it when the view leaves its window.
    public func relink() {
        guard let hosted, let frames else { return }
        relinks += 1
        frames.relink(hosted)
        refresh()
    }

    /// Tests: the display link falls silent while the frames believe it runs.
    @_spi(Test) public func stallFrames() { frames?.stall() }

    /// Frames drawn so far (synchronous and paced).
    @_spi(Test) public var drawnFrames: Int {
        core.withDrawLock { drawn }
    }

    /// Tests: the newest frame the layer shows, and the frame that shows what the terminal holds now: the next one
    /// while a change waits for its refresh, else the newest drawn (which can still be on the GPU).
    @_spi(Test) public var presentation: (shown: Int, holding: Int) {
        let drawn = drawnFrames, pending = frames?.pending == true
        shownLock.lock()
        defer { shownLock.unlock() }
        return (shown, drawn + (pending ? 1 : 0))
    }

    public func locked<T>(_ body: () throws -> T) rethrows -> T {
        try core.locked(body)
    }

    /// Stops timers for a closed session.
    public func close() {
        blinkTimer?.cancel()
    }

    deinit {
        blinkTimer?.cancel()
        animation?.cancel()
        frames?.stop()
    }

    /// The surface's queued work: its messages and scrollbar for the host, and a frame (callers may
    /// have changed the screen). `urgent`: the host's own action (a key, a scroll, a resize, a
    /// selection), drawn at the next refresh; false for the work output brought (FrameDemand).
    public func pump(urgent: Bool = true) {
        core.locked {
            core.drainMessages()
            updateSyncHold()
        }
        frames?.request(urgent: urgent)
    }

    /// Parsing, pumping and drawing can each see a new hold first. Keep one scheduled check across holds. (`lock`)
    private func updateSyncHold() {
        guard let id = core.surface.terminal.synchronizedOutputID else {
            syncHold = nil
            return
        }
        guard syncHold?.id != id else { return }
        let deadline = DispatchTime.now() + .seconds(1)
        syncHold = (id, deadline)
        if !syncCheckPending {
            syncCheckPending = true
            checkSync(at: deadline)
        }
    }

    private func checkSync(at deadline: DispatchTime) {
        DispatchQueue.global(qos: .userInteractive).asyncAfter(deadline: deadline) { [weak self] in
            guard let self else { return }
            let expired = self.core.locked {
                self.updateSyncHold()
                if let next = self.syncHold?.deadline, next > .now() {
                    self.checkSync(at: next)
                    return false
                }
                self.syncCheckPending = false
                self.syncHold = nil
                return self.core.surface.terminal.expireSynchronizedOutput()
            }
            if expired { self.frames?.request() }
        }
    }

    /// One frame into `target` (tests: their own texture); `completed` when the GPU is done.
    @_spi(Test) @discardableResult
    public func render(into target: MTLTexture, completed: (() -> Void)? = nil) -> MTLCommandBuffer? {
        core.withDrawLock { frame(into: target, completed: completed) }
    }

    /// A frame the layer shows (Ghostty's drawFrame + Frame.complete): drawn into the next target
    /// at the layer's pixel size (a new target when that changed), shown when the GPU is done;
    /// `sync` (a resize, on the main queue): waits for it and shows it now.
    func present(sync: Bool) {
        core.withDrawLock {
            guard !released else { return }
            let (bounds, scale) = (surfaceLayer.bounds, surfaceLayer.contentsScale)
            let dimensions = { (value: CGFloat) -> Int? in
                let pixels = Double(value * scale)
                guard pixels.isFinite, pixels >= 1, pixels <= Double(RenderSize.maxPixelDimension) else { return nil }
                return Int(pixels)
            }
            guard let width = dimensions(bounds.width), let height = dimensions(bounds.height) else { return }
            let i = nextTarget
            nextTarget = (nextTarget + 1) % targets.count
            if targets[i].map({ IOSurfaceGetWidth($0.surface) != width || IOSurfaceGetHeight($0.surface) != height }) ?? true {
                targets[i] = makeTarget(width, height)
            }
            guard let target = targets[i] else { return }
            drawn += 1
            let n = drawn
            if sync {
                // A frame the GPU finishes after the wait is shown when it does (never left undrawn until the next one).
                let finished = DispatchSemaphore(value: 0), state = NSLock()
                var (done, late) = (false, false)
                guard frame(into: target.texture, completed: { [weak self] in
                    state.lock(); done = true; let shownLate = late; state.unlock()
                    finished.signal()
                    if shownLate { DispatchQueue.main.async { self?.show(target.surface, n) } }
                }) != nil else { return }
                if finished.wait(timeout: .now() + .milliseconds(250)) == .success { return show(target.surface, n) }
                state.lock(); late = !done; let finishedMeanwhile = done; state.unlock()
                if finishedMeanwhile { show(target.surface, n) }
            } else {
                _ = frame(into: target.texture, completed: { [weak self] in DispatchQueue.main.async { self?.show(target.surface, n) } })
            }
        }
    }

    /// On the main queue (Ghostty's setSurface: no artifacts against the window's own layout): the
    /// layer's contents become frame `n`, unless a newer frame is shown or the layer's size moved on
    /// since it was drawn (Ghostty's setSurfaceCallback discards those).
    func show(_ surface: IOSurfaceRef, _ n: Int) {
        shownLock.lock()
        defer { shownLock.unlock() }
        let (bounds, scale) = (surfaceLayer.bounds, surfaceLayer.contentsScale)
        let width = Double(bounds.width * scale), height = Double(bounds.height * scale)
        guard width.isFinite, height.isFinite, width >= 0, height >= 0,
              width <= Double(RenderSize.maxPixelDimension), height <= Double(RenderSize.maxPixelDimension),
              n > shown, IOSurfaceGetWidth(surface) == Int(width), IOSurfaceGetHeight(surface) == Int(height) else { return }
        shown = n
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        surfaceLayer.contents = surface
        CATransaction.commit()
    }

    /// metal/Target.zig: a 32BGRA IOSurface tagged Display P3 (the shaders convert sRGB colors to
    /// it, load_color) and a texture drawing into it.
    func makeTarget(_ width: Int, _ height: Int) -> (surface: IOSurfaceRef, texture: MTLTexture)? {
        guard (1...RenderSize.maxPixelDimension).contains(width), (1...RenderSize.maxPixelDimension).contains(height) else { return nil }
        let properties: [CFString: Any] = [kIOSurfaceWidth: width, kIOSurfaceHeight: height, kIOSurfaceBytesPerElement: 4, kIOSurfacePixelFormat: kCVPixelFormatType_32BGRA]
        guard let surface = IOSurfaceCreate(properties as CFDictionary), let p3 = CGColorSpace(name: CGColorSpace.displayP3)?.copyPropertyList() else { return nil }
        IOSurfaceSetValue(surface, kIOSurfaceColorSpace, p3)
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: core.metal.pixelFormat, width: width, height: height, mipmapped: false)
        (d.usage, d.storageMode) = (.renderTarget, core.device.hasUnifiedMemory ? .shared : .managed)
        return core.device.makeTexture(descriptor: d, iosurface: surface, plane: 0).map { (surface, $0) }
    }

    /// Only what reads the terminal happens under the lock (Ghostty's renderer: RenderState.update
    /// under the mutex, the cells rebuilt after it). A changed scrollbar goes to the host through the main queue's pump. (drawLock)
    func frame(into target: MTLTexture, completed: (() -> Void)?) -> MTLCommandBuffer? {
        let (snapshot, due, held) = core.locked { () -> (SurfaceSnapshotCoordinator.Snapshot, UInt64?, Bool) in
            // Animations advance before the snapshot (a new frame changes what is drawn).
            let now = DispatchTime.now().uptimeNanoseconds
            let due = core.surface.terminal.animationTick((now - clock) / 1_000_000)
            // Keep the previous complete cells and images until the application ends its frame.
            // A new renderer or a new grid needs its first snapshot even during synchronized output.
            let surface = core.surface
            let geometry = (grid: surface.terminal.grid, screen: surface.size.screen, rebuilds: core.rebuilds)
            updateSyncHold()
            if syncHold != nil, let previous = snapshotGeometry, previous.grid == geometry.grid,
               previous.screen == geometry.screen, previous.rebuilds == geometry.rebuilds {
                return (.init(preedit: surface.preedit, size: surface.size, scrollbar: surface.terminal.scrollbar,
                              searchRefreshDelay: nil), due, true)
            }
            snapshotGeometry = geometry
            let snapshot = core.captureSnapshot(blinkVisible: blinkVisible, now: now, updateKittyImages: true)
            return (snapshot, due, false)
        }
        if let due {
            if animation == nil {
                animation = DispatchSource.makeTimerSource(queue: .global(qos: .userInteractive))
                animation!.setEventHandler { [weak self] in self?.frames?.request() }
                animation!.resume()
            }
            animation!.schedule(deadline: .now() + .milliseconds(Int(due)))
        }
        if snapshot.scrollbar != scrollbar {
            scrollbar = snapshot.scrollbar
            DispatchQueue.main.async { [weak self] in self?.pump(urgent: false) }
        }
        return core.draw(snapshot, into: target, useDisplayP3: true, keepDirty: held, completed: completed)
    }

    // MARK: the host's view

    /// The view's size in pixels.
    public func setSize(width: Int, height: Int) {
        core.locked { core.surface.setSize(width: width, height: height) }
        pump()
    }

    /// The view's backing scale: fonts and padding at the new resolution (Ghostty's content scale callback).
    public func setScale(_ scale: Double) {
        if core.setScale(scale, onScaleChanged: { surfaceLayer.contentsScale = $0 }) {
            pump()
        }
    }

    /// Focus (the cursor blinks only while focused; focus shows it again).
    public func setFocus(_ focused: Bool) {
        locked {
            surface.focus(focused)
            if focused, blinkTimer == nil { blinkVisible = true }
        }
        if !focused { blinkTimer?.cancel(); blinkTimer = nil } else if blinkTimer == nil { runBlink() }
        pump()
    }

    /// Starts (again) the cursor's 600 ms phases.
    func runBlink() {
        blinkTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(queue: .main)
        timer.schedule(deadline: .now() + .milliseconds(600), repeating: .milliseconds(600))
        timer.setEventHandler { [weak self] in
            guard let self else { return }
            self.locked { self.blinkVisible.toggle() }
            self.pump(urgent: false)
        }
        timer.resume()
        blinkTimer = timer
    }

    /// Hidden (occluded): no frames, the process keeps running; its GPU memory goes back after a retention or on
    /// memory pressure (`release`). Shown: a whole frame, drawn at once when the memory was released (the layer
    /// shows it before the view appears, never an empty frame).
    public func setVisible(_ visible: Bool, release: HiddenResources.Policy = .afterRetention) {
        if core.setVisible(visible, release: release) {
            core.withDrawLock { released = false }
            present(sync: true)
        }
        frames?.show(visible)
        pump()
    }

    /// The hidden session's GPU memory back to the system (main queue): the swap chain's IOSurfaces and, unless
    /// `keepingShownFrame`, the layer's reference to the shown one; the renderer's buffers and textures. A frame still
    /// in flight is never shown.
    func releaseResources(keepingShownFrame: Bool = false) {
        core.withDrawLock {
            released = true
            (targets, nextTarget) = ([nil, nil, nil], 0)
            core.metal.releaseResources()
            shownLock.lock()
            shown = drawn
            if !keepingShownFrame {
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                surfaceLayer.contents = nil
                CATransaction.commit()
            }
            shownLock.unlock()
        }
    }

    /// Bytes of GPU memory the session holds for drawing: its targets and the renderer's (checks).
    @_spi(Test) public var gpuBytes: Int {
        core.withDrawLock {
            targets.reduce(core.rendererBytes) { $0 + ($1.map { IOSurfaceGetAllocSize($0.surface) } ?? 0) }
        }
    }

    /// A frame now (a whole one).
    public func refresh() {
        core.markDirty()
        pump()
    }

    /// A new config (ghostty_app_update_config): colors, options and bindings at once; fonts and
    /// padding when they changed.
    public func configure(_ config: Config) {
        core.configure(config) { _, config in
            // A translucent background needs a layer the window composites rather than one it treats as covering.
            surfaceLayer.isOpaque = config.backgroundOpacity >= 1
        }
        pump()
    }

}
#endif
