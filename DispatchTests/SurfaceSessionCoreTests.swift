import Metal
import XCTest
@_spi(Test) import Term
@_spi(Test) import TermApple

/// The engine boundary both native terminal sessions use, without a display link, GPU or live transport.
final class SurfaceSessionCoreTests: XCTestCase {
    private func surface() -> Surface {
        Surface(terminal: Terminal(TerminalOptions(cols: 40, rows: 4)), options: HandlerOptions(),
                size: RenderSize(screen: (400, 80), cell: (10, 20)),
                now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
    }

    private func feed(_ surface: Surface, _ text: String) {
        Array(text.utf8).withUnsafeBufferPointer { surface.feed($0) }
    }

    func testSnapshotSearchRefreshSchedulesTheFinalOutputOnce() throws {
        let terminal = surface()
        feed(terminal, "alpha")
        XCTAssertTrue(terminal.bindingAction(Array("search:alpha".utf8)))
        XCTAssertTrue(terminal.bindingAction(Array("navigate_search:next".utf8)))
        var cells = try SurfaceSessionCore.cells(Config(), 1)
        var coordinator = SurfaceSnapshotCoordinator(), state = RenderState()
        func frame(_ milliseconds: UInt64) -> SurfaceSnapshotCoordinator.Snapshot {
            let snapshot = coordinator.capture(terminal, cells: &cells, look: DrawConfig(), blinkVisible: true,
                                               state: &state, now: milliseconds * 1_000_000)
            _ = cells.contents(preedit: snapshot.preedit, state: &state)
            state.dirty = .false
            return snapshot
        }
        XCTAssertNil(frame(0).searchRefreshDelay)
        XCTAssertEqual(state.highlights[0].filter { !$0.selected }.map(\.x), [0...4])
        feed(terminal, " alpha")
        XCTAssertEqual(frame(8).searchRefreshDelay, 16_000_000)
        XCTAssertEqual(state.highlights[0].filter { !$0.selected }.count, 1, "The second match waits for the search interval")
        XCTAssertNil(frame(16).searchRefreshDelay, "An outstanding wakeup is shared by successive frames")
        coordinator.searchRefreshFired()
        XCTAssertNil(frame(24).searchRefreshDelay)
        XCTAssertEqual(state.highlights[0].filter { !$0.selected }.map(\.x).sorted { $0.lowerBound < $1.lowerBound }, [0...4, 6...10])
        XCTAssertEqual(state.highlights[0].filter(\.selected).map(\.x), [0...4], "The selected match keeps its location")
        XCTAssertTrue(terminal.bindingAction(Array("end_search".utf8)))
        _ = frame(25)
        XCTAssertTrue(state.highlights.allSatisfy(\.isEmpty), "Ending search clears copied highlights even without new output")
    }

    func testFontFeaturesInvalidateTheRendererAndColoursReuseIt() {
        let initial = Config()
        var next = initial
        next.fontFeatures = [FontFeature("calt", 0), FontFeature("liga", 0)]
        XCTAssertTrue(SurfaceSessionCore.needsRendererRebuild(from: initial, to: next))
        XCTAssertFalse(SurfaceSessionCore.needsRendererRebuild(from: next, to: next))
        var reordered = next
        reordered.fontFeatures.reverse()
        XCTAssertTrue(SurfaceSessionCore.needsRendererRebuild(from: next, to: reordered), "Feature order is significant")
        XCTAssertTrue(SurfaceSessionCore.needsRendererRebuild(from: next, to: initial), "Turning ligatures back on rebuilds too")

        for line in ["font-family = Menlo", "font-size = 18", "window-padding-x = 9", "window-padding-y = 7", "adjust-cell-height = 5"] {
            var changed = initial
            changed.load(Array(line.utf8))
            XCTAssertTrue(SurfaceSessionCore.needsRendererRebuild(from: initial, to: changed), line)
        }
        next = initial
        next.minimumContrast = 4.5
        next.background = RGB(r: 1, g: 2, b: 3)
        XCTAssertFalse(SurfaceSessionCore.needsRendererRebuild(from: initial, to: next), "Colour changes reuse shaping caches")
    }

    func testConfiguredFontFeaturesReachTheShaper() throws {
        let initial = Config()
        var disabled = initial
        disabled.fontFeatures = [FontFeature("calt", 0), FontFeature("liga", 0), FontFeature("dlig", 0)]
        func atlas(_ config: Config) throws -> [UInt8] {
            let terminal = surface()
            feed(terminal, "-> => == != ===")
            var cells = try SurfaceSessionCore.cells(config, 2)
            var coordinator = SurfaceSnapshotCoordinator(), state = RenderState()
            let snapshot = coordinator.capture(terminal, cells: &cells, look: DrawConfig(), blinkVisible: true, state: &state, now: 0)
            _ = cells.contents(preedit: snapshot.preedit, state: &state)
            return cells.gray.data
        }
        XCTAssertNotEqual(try atlas(initial), try atlas(disabled), "JetBrains Mono's ligatures must change the actual glyphs")
        XCTAssertEqual(SurfaceSessionCore.padding(initial, 2).left, SurfaceSessionCore.padding(disabled, 2).left)
    }

    func testFrameDemandPausesCoalescesAndRestoresHiddenFrames() {
        let demand = FrameDemand()
        XCTAssertTrue(demand.frame(), "The first refresh draws")
        XCTAssertFalse(demand.frame(), "An idle refresh pauses")
        XCTAssertTrue(demand.request(), "A paused link wakes once")
        XCTAssertFalse(demand.request(), "More changes share that wakeup")
        XCTAssertTrue(demand.frame())
        XCTAssertFalse(demand.show(false))
        XCTAssertFalse(demand.request(), "Output stays dirty while hidden")
        XCTAssertFalse(demand.frame(), "Hidden links pause with output waiting")
        XCTAssertTrue(demand.show(true))
        XCTAssertTrue(demand.frame(), "Showing draws retained output")
        XCTAssertFalse(demand.frame())
        XCTAssertTrue(demand.show(true), "Showing also redraws an unchanged terminal")
        XCTAssertTrue(demand.frame())
    }

    /// Output alone draws at its pace and keeps its change for a later refresh; input, and output for a quarter
    /// second after it, draws at the next refresh.
    func testFrameDemandPacesOutputButNotInput() {
        let demand = FrameDemand()
        demand.pace(60)
        let start = 100.0, refresh = 1.0 / 120
        XCTAssertEqual(demand.frame(at: start), .draw, "The first refresh draws")
        XCTAssertFalse(demand.fast(at: start), "Output alone asks for its pace")
        _ = demand.request(urgent: false, at: start + refresh / 2)
        XCTAssertEqual(demand.frame(at: start + refresh), .wait, "Output drawn a 120 Hz refresh ago waits")
        XCTAssertEqual(demand.frame(at: start + 2 * refresh), .draw, "and draws a 60 Hz frame later")
        XCTAssertEqual(demand.frame(at: start + 3 * refresh), .pause, "Nothing new: the link pauses")
        let key = start + 3.5 * refresh
        XCTAssertEqual(demand.request(urgent: true, at: key).hurry, true, "Input speeds a paced link up")
        XCTAssertEqual(demand.frame(at: start + 4 * refresh), .draw)
        XCTAssertTrue(demand.fast(at: start + 4 * refresh))
        _ = demand.request(urgent: false, at: start + 4.5 * refresh)
        XCTAssertEqual(demand.frame(at: start + 5 * refresh), .draw, "The echo after a key draws at once")
        XCTAssertFalse(demand.request(urgent: true, at: key + 0.1).hurry, "Already fast: no second hurry")
        let later = key + 0.1 + FrameDemand.inputWindow + refresh
        XCTAssertFalse(demand.fast(at: later), "After the window, output goes back to its pace")
        _ = demand.request(urgent: false, at: later)
        XCTAssertEqual(demand.frame(at: later), .draw)
        _ = demand.request(urgent: false, at: later)
        XCTAssertEqual(demand.frame(at: later + refresh), .wait)
        demand.pace(0)
        XCTAssertEqual(demand.frame(at: later + refresh), .draw, "No pace: every refresh with a change draws")
        XCTAssertTrue(demand.fast(at: later + refresh))
    }

    /// A demand with its own input window (the phone's, where a key's echo crosses the link to the host and back)
    /// keeps output at every refresh that long after input, then paces it again.
    func testFrameDemandKeepsItsOwnInputWindow() {
        let demand = FrameDemand(inputWindow: 1)
        demand.pace(30)
        let start = 100.0, refresh = 1.0 / 120
        XCTAssertEqual(demand.frame(at: start), .draw)
        XCTAssertTrue(demand.request(urgent: true, at: start).hurry)
        XCTAssertEqual(demand.frame(at: start + refresh), .draw)
        let echo = start + FrameDemand.inputWindow + 0.2
        _ = demand.request(urgent: false, at: echo)
        XCTAssertEqual(demand.frame(at: echo), .draw)
        _ = demand.request(urgent: false, at: echo + refresh / 2)
        XCTAssertEqual(demand.frame(at: echo + refresh), .draw, "Past the Mac's quarter second, an echo still draws at once")
        XCTAssertTrue(demand.fast(at: echo + refresh))
        let later = start + 1 + refresh
        XCTAssertFalse(demand.fast(at: later), "After its own window, output goes back to its pace")
        _ = demand.request(urgent: false, at: later)
        XCTAssertEqual(demand.frame(at: later), .draw)
        _ = demand.request(urgent: false, at: later + refresh / 2)
        XCTAssertEqual(demand.frame(at: later + refresh), .wait)
    }

    func testFrameDemandRelinksAfterADisplayFallsSilent() {
        let demand = FrameDemand()
        XCTAssertTrue(demand.frame())
        demand.stall()
        XCTAssertFalse(demand.request(), "A vanished running link cannot be woken by demand alone")
        demand.relink()
        XCTAssertTrue(demand.frame(), "The replacement link draws immediately")
        _ = demand.show(false)
        demand.relink()
        XCTAssertFalse(demand.frame(), "A replacement link still respects visibility")
        XCTAssertTrue(demand.show(true))
        XCTAssertTrue(demand.frame())
    }

    func testMetalSurfaceSessionConfigureScaleAndVisibility() throws {
        guard let device = MTLCreateSystemDefaultDevice() else { throw XCTSkip("No Metal device") }
        let core = try MetalSurfaceSession(device: device, config: Config(), scale: 1)
        core.applyConfig { look, _ in look.bold = .bright }
        XCTAssertNotNil(core.look.bold)
        XCTAssertEqual(core.state.dirty, .full)

        let initialCell = core.withDrawLock { core.cellSize }
        var bigger = core.config
        bigger.load(Array("font-size = 24".utf8))
        core.configure(bigger)
        XCTAssertEqual(core.config.fontSize, 24)
        XCTAssertGreaterThan(core.withDrawLock { core.cellSize.height }, initialCell.height)

        var observedScale: Double?
        XCTAssertFalse(core.setScale(1) { observedScale = $0 })
        XCTAssertNil(observedScale)
        XCTAssertTrue(core.setScale(2) { observedScale = $0 })
        XCTAssertEqual(observedScale, 2)
        XCTAssertEqual(core.scale, 2)

        var releasedPolicy: HiddenResources.Policy?
        core.onReleaseResources = { releasedPolicy = $0 }
        XCTAssertFalse(core.setVisible(false, release: .onMemoryPressure))
        XCTAssertEqual(core.hiddenResources.hiddenPolicy, .onMemoryPressure)
        core.hiddenResources.releaseNow()
        XCTAssertEqual(releasedPolicy, .onMemoryPressure)
        XCTAssertTrue(core.setVisible(true))
        XCTAssertEqual(core.state.dirty, .full)
    }

    func testMetalSurfaceSessionSnapshotPrepareAndDraw() throws {
        guard let device = MTLCreateSystemDefaultDevice() else { throw XCTSkip("No Metal device") }
        let core = try MetalSurfaceSession(device: device, config: Config(), scale: 1)
        core.applyConfig()
        core.locked {
            core.surface.setSize(width: 200, height: 80)
            feed(core.surface, "hello\r\n")
            core.drainMessages()
        }

        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: core.metal.pixelFormat, width: 200, height: 80, mipmapped: false)
        (descriptor.usage, descriptor.storageMode) = (.renderTarget, .shared)
        let target = try XCTUnwrap(device.makeTexture(descriptor: descriptor))

        let commands = core.withDrawLock { () -> MTLCommandBuffer? in
            let snapshot = core.locked { core.captureSnapshot(blinkVisible: true, now: 0) }
            let frame = core.prepareFrame(from: snapshot)
            XCTAssertEqual(core.state.dirty, .false)
            return core.draw(frame, into: target)
        }
        let committed = try XCTUnwrap(commands)
        committed.waitUntilCompleted()
        XCTAssertEqual(committed.status, .completed)
    }
}
