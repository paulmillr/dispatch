import Darwin
import Metal
import XCTest
@_spi(Test) import Term
@_spi(Test) import TermApple
@testable import DispatchApp

/// The Swift terminal's session and process lifecycle below Dispatch's views.
@MainActor
final class SwiftTerminalSessionTests: RecordedCase {
    func testSearchMatchesAreHighlightedUntilTheSearchEnds() throws {
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        session.setSize(width: 400, height: 120)
        session.locked { Array("plain text\r\nfind me here\r\n".utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        func pixels() -> [UInt8] {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 400, height: 120, mipmapped: false)
            (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
            let target = session.device.makeTexture(descriptor: descriptor)!
            guard let commands = session.render(into: target) else { XCTFail("Metal frame was not submitted"); return [] }
            commands.waitUntilCompleted()
            var bytes = [UInt8](repeating: 0, count: 400 * 120 * 4)
            target.getBytes(&bytes, bytesPerRow: 400 * 4, from: MTLRegionMake2D(0, 0, 400, 120), mipmapLevel: 0)
            return bytes
        }
        func action(_ name: String) { _ = session.locked { session.surface.bindingAction(Array(name.utf8)) } }
        let plain = pixels()
        action("search:find")
        let found = pixels()
        XCTAssertNotEqual(found, plain, "The match is highlighted")
        XCTAssertFalse(session.locked { session.surface.searchHighlights.changed }, "The frame took the highlights")
        XCTAssertEqual(session.locked { session.surface.searchHighlights.matches.count }, 1)
        action("end_search")
        XCTAssertEqual(pixels(), plain, "Ending the search draws the rows as before")

        action("search:find")
        _ = pixels()
        session.locked { Array("find again\r\n".utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        let deadline = Date(timeIntervalSinceNow: 2)
        while session.locked({ session.surface.searchHighlights.matches.count }) < 2, Date() < deadline {
            _ = pixels()
            Thread.sleep(forTimeInterval: 0.005)
        }
        XCTAssertEqual(session.locked { session.surface.searchHighlights.matches.count }, 2, "New output's match is found by a later frame")
    }

    /// Only a web address with a host opens without asking; everything else confirms, by its scheme or, without one, as a
    /// local target (a path `/usr/bin/open` would open, an app or a script among them).
    func testTerminalLinksConfirmNonWebSchemes() {
        XCTAssertNil(TerminalLinkPolicy.confirmationScheme(for: "https://example.com"))
        XCTAssertEqual(TerminalLinkPolicy.confirmationScheme(for: "/tmp/report.txt"), "local")
        XCTAssertEqual(TerminalLinkPolicy.confirmationScheme(for: "report.txt"), "local")
        XCTAssertEqual(TerminalLinkPolicy.confirmationScheme(for: "https:///no-host"), "https", "a web scheme without a host asks")
        XCTAssertEqual(TerminalLinkPolicy.confirmationScheme(for: "file:///Applications/App.app"), "file")
        XCTAssertEqual(TerminalLinkPolicy.confirmationScheme(for: "ssh://host"), "ssh")
    }

    /// The CPU/GPU boundary rejects inconsistent lengths, formats and uniforms before a shader can
    /// turn them into unchecked buffer or texture addresses. Extreme public initializer values stay
    /// finite instead of trapping while they are narrowed to the Metal ABI.
    func testMetalRendererRejectsUnsafeFrameMetadata() throws {
        let device = try XCTUnwrap(MTLCreateSystemDefaultDevice())
        let renderer = try MetalRenderer(device: device)
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: renderer.pixelFormat, width: 1, height: 1, mipmapped: false)
        (descriptor.usage, descriptor.storageMode) = (.renderTarget, .shared)
        let target = try XCTUnwrap(device.makeTexture(descriptor: descriptor))
        let gray = Atlas(size: 2, format: .grayscale), color = Atlas(size: 2, format: .bgra)
        let background = RGB(r: 0, g: 0, b: 0)
        let valid = Contents(cols: 1, rows: 1, background: background, bg: [0, 0, 0, 0], lists: [[], [], []])
        let uniforms = FrameUniforms(size: RenderSize(screen: (1, 1), cell: (1, 1)), cell: (1, 1), cols: 1, rows: 1, background: background)

        let commands = try XCTUnwrap(renderer.draw(valid, uniforms, gray: gray, color: color, into: target))
        commands.waitUntilCompleted()
        XCTAssertEqual(commands.status, .completed)

        let short = Contents(cols: 1, rows: 1, background: background, bg: [0, 0, 0], lists: [[], [], []])
        XCTAssertNil(renderer.draw(short, uniforms, gray: gray, color: color, into: target))
        XCTAssertNil(renderer.draw(valid, uniforms, gray: gray, color: Atlas(size: 2, format: .bgr), into: target))
        var mismatched = uniforms
        mismatched.grid = SIMD2(2, 1)
        XCTAssertNil(renderer.draw(valid, mismatched, gray: gray, color: color, into: target))
        mismatched = uniforms
        mismatched.padding.x = .infinity
        XCTAssertNil(renderer.draw(valid, mismatched, gray: gray, color: color, into: target))
        let readOnlyDescriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: renderer.pixelFormat, width: 1, height: 1, mipmapped: false)
        (readOnlyDescriptor.usage, readOnlyDescriptor.storageMode) = (.shaderRead, .shared)
        let readOnlyTarget = try XCTUnwrap(device.makeTexture(descriptor: readOnlyDescriptor))
        XCTAssertNil(renderer.draw(valid, uniforms, gray: gray, color: color, into: readOnlyTarget))

        let extreme = FrameUniforms(size: RenderSize(screen: (0, 0), cell: (0, 0)), cell: (0, 0), cols: .max, rows: -1,
                                    background: background, opacity: .nan, block: (-1, -1, true, background))
        XCTAssertEqual(extreme.grid, SIMD2(UInt16.max, 0))
        XCTAssertEqual(extreme.bgColor.w, 255)
        XCTAssertTrue((0..<16).allSatisfy { extreme.projection[$0].isFinite })
        XCTAssertEqual(extreme.cursorPos, SIMD2(repeating: UInt16.max))

        var atlas = Atlas(size: 8, format: .grayscale)
        let original = atlas.data
        XCTAssertNil(atlas.reserve(-1, 4))
        XCTAssertNil(atlas.reserve(4, .max))
        atlas.set(x: 7, y: 7, width: 2, height: 2, [1])
        XCTAssertEqual(atlas.data, original)

        let huge = RenderSize(screen: (.max, .max), cell: (0, 0), padding: (.max, .max, .max, .max))
        XCTAssertEqual(huge.grid.cols, 1)
        XCTAssertEqual(huge.grid.rows, 1)
        XCTAssertEqual(RenderSize.contentScale(.infinity), 1)
        XCTAssertEqual(RenderSize.contentScale(100), 16)
        XCTAssertEqual(RenderSize.pixels(points: .max, dpi: .infinity), 0)
    }

    func testSynchronizedOutputKeepsTheLastFrameUntilEndOrTimeout() async throws {
        let session = try Session(config: Config(), scale: 1, machine: System.machine.launch)
        let width = 240, height = 100
        session.setSize(width: width, height: height)
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: width, height: height, mipmapped: false)
        (descriptor.usage, descriptor.storageMode) = (.renderTarget, .shared)
        let target = try XCTUnwrap(session.device.makeTexture(descriptor: descriptor))
        func pixels() throws -> [UInt8] {
            let commands = try XCTUnwrap(session.render(into: target))
            commands.waitUntilCompleted()
            var bytes = [UInt8](repeating: 0, count: width * height * 4)
            target.getBytes(&bytes, bytesPerRow: width * 4, from: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0)
            return bytes
        }
        func feed(_ text: String) {
            session.locked { Array(text.utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
            session.pump()
        }
        feed("first")
        let first = try pixels()
        feed("\u{1B}[?2026h\rsecond")
        XCTAssertEqual(try pixels(), first)
        feed("\u{1B}[?2026l")
        let second = try pixels()
        XCTAssertNotEqual(second, first)
        feed("\u{1B}[?2026h\rthird")
        XCTAssertEqual(try pixels(), second)
        try await TestSupport.eventually(timeout: .milliseconds(2500)) {
            session.locked { session.surface.terminal.synchronizedOutputID == nil }
        }
        XCTAssertNotEqual(try pixels(), second)
    }

    /// New fonts (size, family, padding, scale) replace the glyph atlases while earlier frames keep
    /// their textures: a reconfigured session must draw exactly like a fresh one, in every in-flight frame.
    func testReconfiguredSessionDrawsLikeAFreshOne() throws {
        let text = Array("Hello, terminal: ABC xyz 0123 ->\r\nsecond line with the same glyphs".utf8)
        func session(_ size: Int) throws -> Session {
            let session = try Session(config: SwiftEngine.parse("font-size = \(size)", dark: true), scale: 2, machine: System.machine.launch)
            session.setSize(width: 640, height: 240)
            session.locked { text.withUnsafeBufferPointer { session.surface.feed($0) } }
            return session
        }
        func pixels(_ session: Session) -> [UInt8] {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 640, height: 240, mipmapped: false)
            (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
            let target = session.device.makeTexture(descriptor: descriptor)!
            guard let commands = session.render(into: target) else { XCTFail("Metal frame was not submitted"); return [] }
            commands.waitUntilCompleted()
            var bytes = [UInt8](repeating: 0, count: 640 * 240 * 4)
            target.getBytes(&bytes, bytesPerRow: 640 * 4, from: MTLRegionMake2D(0, 0, 640, 240), mipmapLevel: 0)
            return bytes
        }
        let reconfigured = try session(13)
        for _ in 0..<3 { _ = pixels(reconfigured) }  // every in-flight frame has uploaded the old atlases
        reconfigured.configure(SwiftEngine.parse("font-size = 14", dark: true))
        let expected = pixels(try session(14))
        for frame in 0..<3 { XCTAssertTrue(pixels(reconfigured) == expected, "frame \(frame) differs from a fresh session") }
    }

    /// ⌘K's clear_screen: at a prompt the screen and scrollback empty; under running output the rows
    /// above the cursor go and its row moves to the top; the alternate screen is left to its program.
    func testClearScreenErasesHistoryAndKeepsTheAlternateScreen() throws {
        func session(_ bytes: String) throws -> Session {
            let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
            session.setSize(width: 400, height: 120)
            let history = (1...40).map { "old \($0)" }.joined(separator: "\r\n") + "\r\n"
            session.locked { Array((history + bytes).utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
            return session
        }
        func lines(_ session: Session, _ tag: PointTag) -> [String] {
            session.locked { String(decoding: session.surface.readText(tag), as: UTF8.self) }
                .split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        }
        let clear = Array("clear_screen".utf8)
        let prompt = try session("\u{1B}]133;A\u{07}$ ")
        XCTAssertTrue(prompt.locked { prompt.surface.bindingAction(clear) })
        XCTAssertEqual(lines(prompt, .screen), [], "Nothing stays in the screen or its history at a prompt")
        let running = try session("first\r\nsecond\r\ncurrent")
        XCTAssertTrue(running.locked { running.surface.bindingAction(clear) })
        XCTAssertEqual(lines(running, .screen), ["current"])
        XCTAssertEqual(lines(running, .history), [])
        let alternate = try session("\u{1B}[?1049hfull screen")
        XCTAssertFalse(alternate.locked { alternate.surface.bindingAction(clear) })
        XCTAssertEqual(lines(alternate, .active), ["full screen"])
    }

    /// What a tab showed before an SSH session (Surface.markRows) never reaches that session's helper
    /// (readUnmarkedText): the session's own rows read normally, each on its row's line, and the earlier
    /// text stays blank wherever the session's output moves it, until a clear erases it.
    func testMarkedRowsStayHiddenWhereverLaterOutputMovesThem() {
        func surface(_ before: String = "local secret one\r\nlocal secret two\r\n$ ssh host\r\n") -> Surface {
            let surface = Surface(terminal: Terminal(TerminalOptions(cols: 20, rows: 6)), options: HandlerOptions(),
                                  size: RenderSize(screen: (200, 120), cell: (10, 20)), now: { 0 }, entropy: { [UInt8](repeating: 0, count: $0) })
            feed(surface, before)
            surface.markRows()
            feed(surface, "remote 1\r\nremote 2")
            return surface
        }
        func feed(_ surface: Surface, _ text: String) { Array(text.utf8).withUnsafeBufferPointer { surface.feed($0) } }
        func resize(_ surface: Surface, cols: Int, rows: Int) {
            surface.resize(cols: cols, rows: rows)
            surface.drain(reply: { _ in }, event: { _ in })
        }
        func unmarked(_ surface: Surface) -> String { String(decoding: surface.readUnmarkedText(), as: UTF8.self) }
        func assertHidden(_ surface: Surface, _ step: String, remote: Bool = true, line: UInt = #line) {
            let text = unmarked(surface), all = String(decoding: surface.readText(.active), as: UTF8.self)
            XCTAssertTrue(all.contains("secret") || all.contains("ssh host"), "\(step): the earlier text is still on screen", line: line)
            XCTAssertFalse(text.contains("secret") || text.contains("ssh") || text.contains("local"), "\(step): \(text.debugDescription)", line: line)
            if remote { XCTAssertTrue(text.contains("remote"), "\(step): the session's rows stay readable", line: line) }
        }

        XCTAssertEqual(unmarked(surface()), "\n\n\nremote 1\nremote 2", "One blank line per earlier row keeps rows on their lines")
        // A remote program pulling the earlier rows back into view: inserted lines, reverse index and scroll
        // down push them below its cursor, left/right margins move their cells, and a top-anchored region
        // scrolls above its cursor while the rows below keep their place.
        for (step, bytes) in [("insert lines", "\u{1B}[1;6r\u{1B}[1;1H\u{1B}[3L"), ("reverse index", "\u{1B}[1;1H\u{1B}M\u{1B}M\u{1B}M"),
                              ("scroll down", "\u{1B}[3T"), ("margins", "\u{1B}[?69h\u{1B}[1;10s\u{1B}[3L"),
                              ("scroll above", "\u{1B}[1;2r\u{1B}[2;1H\n\n\n")] {
            let shuffled = surface()
            feed(shuffled, bytes)
            // Only the region scrolling above its cursor keeps the session's rows on screen.
            assertHidden(shuffled, step, remote: step == "scroll above")
        }
        // Reflow on a narrower and a wider grid, and history coming back into view on a taller one.
        let resized = surface()
        resize(resized, cols: 7, rows: 6)
        assertHidden(resized, "narrower")
        resize(resized, cols: 30, rows: 12)
        assertHidden(resized, "wider and taller")
        // A clear erases the earlier text: what the session draws afterwards reads at once.
        let cleared = surface()
        feed(cleared, "\u{1B}[H\u{1B}[2Jafter clear")
        XCTAssertEqual(unmarked(cleared), "after clear")
        // A full screen showing when the session starts is earlier text too; a new one is the session's.
        let alternate = surface("local primary\r\n\u{1B}[?1049hlocal full screen")
        XCTAssertFalse(unmarked(alternate).contains("local"))
        feed(alternate, "\u{1B}[?1049l")
        XCTAssertFalse(unmarked(alternate).contains("local"))
        feed(alternate, "\u{1B}[?1049hremote full screen")
        XCTAssertEqual(unmarked(alternate), String(decoding: alternate.readText(.active), as: UTF8.self))
        XCTAssertTrue(unmarked(alternate).contains("remote full screen"))
        // Without a mark the text is exactly readText(.active), soft wraps included.
        let plain = Surface(terminal: Terminal(TerminalOptions(cols: 20, rows: 6)), options: HandlerOptions(),
                            size: RenderSize(screen: (200, 120), cell: (10, 20)), now: { 0 }, entropy: { [UInt8](repeating: 0, count: $0) })
        feed(plain, "a line long enough to wrap twice over\r\n\r\nlast")
        XCTAssertEqual(plain.readUnmarkedText(), plain.readText(.active))
    }

    /// What a program offers to type in its box, as Grok does, is italic from the cursor to the box's edge (native.test.rs).
    func testWordsAProgramOffersInItsBoxAreCounted() {
        func offered(_ before: String, _ words: String, _ after: String) -> Int {
            let surface = Surface(terminal: Terminal(TerminalOptions(cols: 40, rows: 2)), options: HandlerOptions(),
                                  size: RenderSize(screen: (400, 40), cell: (10, 20)), now: { 0 }, entropy: { [UInt8](repeating: 0, count: $0) })
            let text = "\(before)\u{1B}7\u{1B}[3m\u{1B}[38;2;88;88;88m\(words)\u{1B}[0m\(after)\u{1B}8"
            Array(text.utf8).withUnsafeBufferPointer { surface.feed($0) }
            return surface.cursorSuggestion()
        }
        XCTAssertEqual(offered("│ ❯ ", "run the tests", "   │"), 13)
        XCTAssertEqual(offered("│ ❯ run", " the tests", "   │"), 10)
        XCTAssertEqual(offered("│ ❯ ", "測試 it", "   │"), 5, "characters, not columns")
        XCTAssertEqual(offered("│ ❯ ", "", "run the tests   │"), 0, "typed, the cursor at its start")
        XCTAssertEqual(offered("│ ❯ ", "run the tests", " now   │"), 0)
        XCTAssertEqual(offered("❯ ", "run the tests", ""), 13, "a bare prompt")
        XCTAssertEqual(offered("> ", "run the tests", ""), 0)
        XCTAssertEqual(offered("│ ❯ ", "", "   │"), 0)
    }

    /// A restored tab shows its saved text dimmed on the primary screen with no process, and reading
    /// history ignores an active alternate screen.
    func testRestoredHistoryPrecedesTheProcessDimmedAndIsReadFromThePrimaryScreen() async throws {
        let config = SwiftEngine.parse("", dark: true)
        let backend = try XCTUnwrap(SwiftBackend(config: config, renderer: NSView(), scale: 1,
                                                 history: TerminalHistoryStore.replay("old one\nold two")))
        defer { AppReplay.retire { backend.close() } }
        XCTAssertTrue(backend.readText(.screen).hasPrefix("old one\nold two"))
        XCTAssertEqual(backend.foregroundPID, 0)
        XCTAssertFalse(backend.needsConfirmQuit, "Nothing runs in a read-only preview")
        backend.session.locked { Array("NEW\r\n".utf8).withUnsafeBufferPointer { backend.session.surface.feed($0) } }
        let lines = backend.readText(.screen).split(separator: "\n", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        XCTAssertEqual(lines.prefix(2), ["old one", "old two"])
        let new = try XCTUnwrap(lines.firstIndex(of: "NEW"))
        func rowIsFaint(_ row: Int) -> Bool {
            backend.session.locked { Array("\u{1B}[\(row);1H".utf8).withUnsafeBufferPointer { backend.session.surface.feed($0) } }
            return backend.cursorFaintTail().faint
        }
        XCTAssertTrue(rowIsFaint(1))
        XCTAssertFalse(rowIsFaint(new + 1))
        backend.session.locked { Array("\u{1B}[?1049hALT".utf8).withUnsafeBufferPointer { backend.session.surface.feed($0) } }
        XCTAssertTrue(backend.readText(.screen).contains("ALT"))
        XCTAssertFalse(backend.readHistory().contains("ALT"))
        XCTAssertTrue(backend.readHistory().hasPrefix("old one\nold two\n"))
        XCTAssertTrue(backend.readHistory().contains("NEW"))
    }

    /// scrollback-limit-bytes as Ghostty reads it (a byte count, `unlimited`, else a diagnostic)
    /// sets how much output a new terminal keeps.
    func testScrollbackLimitSetsWhatANewTerminalKeeps() throws {
        let line = Array((String(repeating: "x", count: 70) + "\r\n").utf8)
        let output = Array([[UInt8]](repeating: line, count: 200_000).joined())
        func kept(_ limit: String) throws -> Int {
            let session = try Session(config: SwiftEngine.parse("scrollback-limit-bytes = \(limit)", dark: true), scale: 1, machine: System.machine.launch)
            session.setSize(width: 800, height: 600)
            return session.locked {
                output.withUnsafeBufferPointer { session.surface.feed($0) }
                return session.surface.readPrimaryText().count
            }
        }
        let small = try kept("2_000_000"), unlimited = try kept("unlimited")
        XCTAssertLessThan(small, output.count / 10)
        XCTAssertEqual(unlimited, 200_000 * 71 - 1, "Every line, joined by newlines")
        XCTAssertEqual(SwiftEngine.parse("scrollback-limit-bytes = lots", dark: true).diagnostics.map(\.key), ["scrollback-limit-bytes"])
    }

    /// cursor-style and cursor-style-blink as Ghostty reads them set the cursor a program has not chosen, in a new
    /// terminal and in an open one reconfigured.
    /// background-opacity: the frame's background (not text or cells with their own background) carries it as alpha,
    /// and the layer stops claiming to cover what is behind it; reconfiguring back to opaque restores both.
    func testBackgroundOpacityTranslucesTheBackgroundOnly() throws {
        let config = SwiftEngine.parse("background = #204060\nbackground-opacity = 0.8", dark: true)
        XCTAssertEqual(config.backgroundOpacity, 0.8)
        XCTAssertTrue(config.diagnostics.isEmpty)
        XCTAssertEqual(SwiftEngine.parse("background-opacity = 3", dark: true).backgroundOpacity, 1, "clamped like Ghostty")
        XCTAssertEqual(SwiftEngine.parse("background-opacity = clear", dark: true).diagnostics.map(\.key), ["background-opacity"])
        let session = try Session(config: config, scale: 1, machine: System.machine.launch)
        session.setSize(width: 200, height: 100)
        func corner() -> [UInt8] {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 200, height: 100, mipmapped: false)
            (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
            let target = session.device.makeTexture(descriptor: descriptor)!
            guard let commands = session.render(into: target) else { XCTFail("Metal frame was not submitted"); return [] }
            commands.waitUntilCompleted()
            var bytes = [UInt8](repeating: 0, count: 4)
            target.getBytes(&bytes, bytesPerRow: 200 * 4, from: MTLRegionMake2D(190, 90, 1, 1), mipmapLevel: 0)
            return bytes
        }
        XCTAssertEqual(Int(corner()[3]), 204, accuracy: 1, "80% of 255")
        XCTAssertFalse(session.layerIsOpaque)
        session.configure(SwiftEngine.parse("background = #204060", dark: true))
        XCTAssertEqual(corner()[3], 255)
        XCTAssertTrue(session.layerIsOpaque)
    }

    func testCursorConfigSetsTheDefaultCursorAndFollowsReconfiguring() throws {
        let session = try Session(config: SwiftEngine.parse("cursor-style = bar\ncursor-style-blink = false", dark: true),
                                  scale: 1, machine: System.machine.launch)
        func defaults() -> CursorDefaults { session.locked { session.surface.terminal.view.cursorDefaults } }
        XCTAssertEqual(defaults().defaultStyle, .bar)
        XCTAssertEqual(defaults().defaultBlink, false)
        session.configure(SwiftEngine.parse("cursor-style = underline", dark: true))
        XCTAssertEqual(defaults().defaultStyle, .underline)
        XCTAssertNil(defaults().defaultBlink, "no cursor-style-blink: the program's blinking mode decides")
        XCTAssertTrue(defaults().isDefault)
        XCTAssertEqual(SwiftEngine.parse("cursor-style = beam\ncursor-style-blink = sometimes", dark: true).diagnostics.map(\.key),
                       ["cursor-style", "cursor-style-blink"])
    }

    /// adjust-cell-height (Settings' line spacing): Ghostty's modifier syntax, its centring of a taller or shorter cell
    /// (Metrics.zig's own cases), a reconfigured session's rows, and box drawing that still joins across them.
    func testAdjustCellHeightCentresTextAndJoinsBoxDrawing() throws {
        XCTAssertEqual(SwiftEngine.parse("adjust-cell-height = 2", dark: true).adjustCellHeight, .absolute(2))
        XCTAssertEqual(SwiftEngine.parse("adjust-cell-height = -150%", dark: true).adjustCellHeight, .percent(0))
        XCTAssertEqual(SwiftEngine.parse("adjust-cell-height = 50%", dark: true).adjustCellHeight, .percent(1.5))
        XCTAssertNil(SwiftEngine.parse("adjust-cell-height = 20%\nadjust-cell-height =", dark: true).adjustCellHeight)
        XCTAssertEqual(SwiftEngine.parse("adjust-cell-height = tall", dark: true).diagnostics.map(\.key), ["adjust-cell-height"])

        // A face 0.33 px above centre: an odd difference puts the extra pixel at the top when growing, the bottom when
        // shrinking. The cursor keeps its height.
        func metrics(_ modifier: MetricModifier) -> CellMetrics {
            var m = CellMetrics(FaceMetrics(FontTables(head: nil, hhea: nil, os2: nil, post: nil), pixels: 100,
                                            FontMeasurements(unitsPerEm: 1000, ascent: 80, descent: 20, leading: 0, capHeight: 70,
                                                             xHeight: 50, maxAdvance: 60, asciiHeight: 90, icWidth: nil)))
            (m.cellHeight, m.cellBaseline, m.underlinePosition, m.strikethroughPosition, m.overlinePosition) = (100, 50, 55, 30, 0)
            (m.faceHeight, m.faceY, m.cursorHeight) = (99.67, 0.33, 100)
            m.adjustCellHeight(modifier)
            return m
        }
        let shorter = metrics(.percent(0.75)), taller = metrics(.percent(1.75))
        XCTAssertEqual([shorter.cellHeight, shorter.cellBaseline, shorter.underlinePosition, shorter.strikethroughPosition, shorter.cursorHeight],
                       [75, 37, 43, 18, 100])
        XCTAssertEqual(shorter.overlinePosition, -12)
        XCTAssertEqual(shorter.faceY, -12.67, accuracy: 1e-9)
        XCTAssertEqual([taller.cellHeight, taller.cellBaseline, taller.underlinePosition, taller.strikethroughPosition, taller.cursorHeight],
                       [175, 87, 93, 68, 100])
        XCTAssertEqual(taller.overlinePosition, 38)
        XCTAssertEqual(taller.faceY, 37.33, accuracy: 1e-9)

        let session = try Session(config: SwiftEngine.parse("font-size = 13", dark: true), scale: 1, machine: System.machine.launch)
        session.setSize(width: 200, height: 120)
        let normal = session.locked { session.surface.size.cell.height }
        session.configure(SwiftEngine.parse("font-size = 13\nadjust-cell-height = 18%", dark: true))
        let (cell, padding) = session.locked { (session.surface.size.cell, session.surface.size.padding) }
        XCTAssertEqual(cell.height, Int((Double(normal) * 1.18).rounded()))
        session.configure(SwiftEngine.parse("font-size = 13\nadjust-cell-height = -6%", dark: true))
        XCTAssertEqual(session.locked { session.surface.size.cell.height }, Int((Double(normal) * 0.94).rounded()))

        // Three relaxed rows of │: the line runs unbroken from the first row's top to the third's bottom.
        session.configure(SwiftEngine.parse("font-size = 13\nadjust-cell-height = 18%", dark: true))
        session.locked { Array("\u{2502}\r\n\u{2502}\r\n\u{2502}".utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 200, height: 120, mipmapped: false)
        (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
        let target = try XCTUnwrap(session.device.makeTexture(descriptor: descriptor))
        let commands = try XCTUnwrap(session.render(into: target), "Metal frame was not submitted")
        commands.waitUntilCompleted()
        var bytes = [UInt8](repeating: 0, count: 200 * 120 * 4)
        target.getBytes(&bytes, bytesPerRow: 200 * 4, from: MTLRegionMake2D(0, 0, 200, 120), mipmapLevel: 0)
        func green(_ x: Int, _ y: Int) -> Int { Int(bytes[(y * 200 + x) * 4 + 1]) }
        let middle = padding.top + cell.height / 2
        let x = try XCTUnwrap((padding.left..<(padding.left + cell.width)).max { green($0, middle) < green($1, middle) })
        let background = green(padding.left + cell.width * 2, middle)
        let gaps = (padding.top..<(padding.top + 3 * cell.height)).filter { green(x, $0) < background + 100 }
        XCTAssertEqual(gaps, [], "│ breaks at rows \(gaps) (cell \(cell), line at x \(x))")
    }

    /// A closed session is freed once its host lets go: nothing it started (timers, frame
    /// pacing) keeps it alive.
    func testClosedSessionIsReleased() async throws {
        weak var released: Session?
        do {
            let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
            released = session
            session.close()
        }
        try await TestSupport.eventually(timeout: .seconds(10)) { released == nil }
    }

    /// A closed terminal's scrollback warms the next one: the next terminal's pages all come from
    /// the blocks the first one left (the first one pays for its memory, the next ones don't). Its
    /// own blocks: the process's shared ones also serve the host app's terminals.
    func testClosedTerminalWarmsTheNext() async throws {
        let blocks = SharedPageBlocks()
        let payload = Array((1...200_000).map { "\($0)\r\n" }.joined().utf8)
        func flood() throws -> Session {
            let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch, blocks: blocks)
            session.setSize(width: 800, height: 600)
            session.locked { payload.withUnsafeBufferPointer { session.surface.feed($0) } }
            return session
        }
        do { try flood().close() }
        try await TestSupport.eventually(timeout: .seconds(10)) { blocks.held > 0 }
        let (held, taken, missed) = (blocks.held, blocks.taken, blocks.missed)
        try flood().close()
        XCTAssertEqual(blocks.missed, missed, "held \(held) after the first, the next took \(blocks.taken - taken)")
    }

    /// Blocks that end give back what they hold: a host's own blocks (like the test above) must not
    /// keep a whole scrollback's memory once it lets them go.
    func testDroppedBlocksFreeTheirMemory() {
        func inUse() -> Int { var s = malloc_statistics_t(); malloc_zone_statistics(nil, &s); return s.size_in_use }
        let count = pageBlocks(scrollbackBytes: TerminalOptions(cols: 1, rows: 1).maxScrollbackBytes ?? 0)
        let before = inUse()
        do {
            let blocks = SharedPageBlocks(cap: count)
            for _ in 0..<count { XCTAssertTrue(blocks.give(.allocate(byteCount: pageBlockBytes, alignment: 16))) }
        }
        XCTAssertLessThan(inUse() - before, count * pageBlockBytes / 2)
    }

    /// Kitty images drawn like Ghostty (renderer/image.zig): at their cells, in the three layers
    /// (below cell backgrounds, below text, above text), the current animation frame, gone when
    /// deleted, moved with the text. Probes are cell centers; where no image may show, the pixel is
    /// the one a session draws from the same input without the kitty commands.
    func testKittyImagesDrawInGhosttysLayers() throws {
        let (width, height) = (480, 320)
        func pixels(_ session: Session) -> [UInt8] {
            let descriptor = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: width, height: height, mipmapped: false)
            (descriptor.usage, descriptor.storageMode) = ([.renderTarget, .shaderRead], .shared)
            let target = session.device.makeTexture(descriptor: descriptor)!
            guard let commands = session.render(into: target) else { XCTFail("Metal frame was not submitted"); return [] }
            commands.waitUntilCompleted()
            var bytes = [UInt8](repeating: 0, count: width * height * 4)
            target.getBytes(&bytes, bytesPerRow: width * 4, from: MTLRegionMake2D(0, 0, width, height), mipmapLevel: 0)
            return bytes
        }
        let sessions = try (0..<2).map { _ in
            let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
            session.setSize(width: width, height: height)
            return session
        }
        func image(_ id: Int, _ rgb: [UInt8], z: Int) -> String {
            "\u{1b}_Ga=T,f=32,s=1,v=1,i=\(id),c=2,r=1,C=1,z=\(z),q=2;" + Data(rgb + [255]).base64EncodedString() + "\u{1b}\\"
        }
        let (red, green, blue, yellow, cyan): ([UInt8], [UInt8], [UInt8], [UInt8], [UInt8]) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255])
        let block = "\u{1b}[38;2;0;0;255m\u{2588}\u{1b}[m"
        // Each step's input, then (column, row, the image color there or nil: as without graphics).
        let steps: [(String, [(Int, Int, [UInt8]?)])] = [
            ("\u{1b}[H" + image(1, red, z: 0), [(0, 0, red), (1, 0, red), (2, 0, nil)]),
            ("\u{1b}[2;1H" + block + "\u{1b}[2;1H" + image(2, green, z: -1), [(0, 1, nil), (1, 1, green)]),
            ("\u{1b}[3;1H\u{1b}[41m \u{1b}[m\u{1b}[3;1H" + image(3, blue, z: Int(Int32.min / 2) - 1), [(0, 2, nil), (1, 2, blue)]),
            ("\u{1b}[4;1H" + block + "\u{1b}[4;1H" + image(4, yellow, z: 1), [(0, 3, yellow), (1, 3, yellow)]),
            ("\u{1b}_Ga=f,i=1,f=32,s=1,v=1,q=2;" + Data(cyan + [255]).base64EncodedString() + "\u{1b}\\\u{1b}_Ga=a,i=1,c=2,q=2\u{1b}\\", [(0, 0, cyan), (1, 1, green)]),
            ("\u{1b}_Ga=d,d=I,i=4,q=2\u{1b}\\", [(0, 3, nil), (1, 3, nil)]),
            ("\u{1b}[999;1H\n", [(1, 0, green), (1, 1, blue), (0, 2, nil)]),
        ]
        let size = sessions[0].locked { sessions[0].surface.size }
        for (i, (input, probes)) in steps.enumerated() {
            let stripped = input.replacingOccurrences(of: #"\x{1b}_G[^\x{1b}]*\x{1b}\\"#, with: "", options: .regularExpression)
            for (session, bytes) in zip(sessions, [input, stripped]) { session.locked { Array(bytes.utf8).withUnsafeBufferPointer { session.surface.feed($0) } } }
            let (drawn, plain) = (pixels(sessions[0]), pixels(sessions[1]))
            for (col, row, color) in probes {
                let x = size.padding.left + col * size.cell.width + size.cell.width / 2, y = size.padding.top + row * size.cell.height + size.cell.height / 2
                let at = (y * width + x) * 4, got = [drawn[at + 2], drawn[at + 1], drawn[at]]
                XCTAssertEqual(got, color ?? [plain[at + 2], plain[at + 1], plain[at]], "step \(i), cell \(col),\(row)")
            }
        }
    }

    /// Sessions keep inline graphics and fail closed on Kitty file or shared-memory requests.
    func testKittyHostMediaCanBeDisabled() throws {
        let url = System.temporary.appendingPathComponent("dispatch-kitty-media-\(System.uuid())")
        try Data([255, 0, 0, 255]).write(to: url)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: url) } }
        let request = "\u{1b}_Ga=q,t=f,f=32,s=1,v=1,S=4,i=7;"
            + Data(url.path.utf8).base64EncodedString() + "\u{1b}\\"
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        let response = session.locked {
            Array(request.utf8).withUnsafeBufferPointer { session.surface.feed($0) }
            var replies: [UInt8] = []
            session.surface.drain(reply: { replies += $0 }, event: { _ in })
            return String(decoding: replies, as: UTF8.self)
        }
        XCTAssertTrue(response.contains("EINVAL: unsupported medium"))
    }

    /// Kitty is ignored before payload buffering when its storage limit is zero. When enabled,
    /// placement metadata is bounded and reports backpressure instead of making rendering quadratic.
    func testKittyGraphicsOptInAndPlacementLimit() throws {
        func feed(_ text: String, to session: Session) -> String {
            session.locked {
                Array(text.utf8).withUnsafeBufferPointer { session.surface.feed($0) }
                var replies: [UInt8] = []
                session.surface.drain(reply: { replies += $0 }, event: { _ in })
                return String(decoding: replies, as: UTF8.self)
            }
        }

        let disabled = try Session(config: SwiftEngine.parse("image-storage-limit = 0", dark: true), scale: 1, machine: System.machine.launch)
        let transmit = "\u{1b}_Ga=t,f=32,s=1,v=1,i=1;" + Data([255, 0, 0, 255]).base64EncodedString() + "\u{1b}\\"
        XCTAssertEqual(feed(transmit, to: disabled), "")
        XCTAssertTrue(disabled.surface.terminal.view.primary.images.images.isEmpty)

        let enabled = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        var commands = "\u{1b}_Ga=t,f=32,s=1,v=1,i=1,q=2;" + Data([255, 0, 0, 255]).base64EncodedString() + "\u{1b}\\"
        for placement in 1...ImageStorage.maxPlacements + 1 {
            commands += "\u{1b}_Ga=p,i=1,p=\(placement),C=1,q=1;\u{1b}\\"
        }
        let replies = feed(commands, to: enabled)
        XCTAssertEqual(enabled.surface.terminal.view.primary.images.placements.count, ImageStorage.maxPlacements)
        XCTAssertTrue(replies.contains("p=\(ImageStorage.maxPlacements + 1);ENOMEM"), replies)
    }

    /// Oversized PNG dimensions are rejected from IHDR, before ImageIO is allowed to construct a
    /// decoded image whose backing allocation is controlled by terminal output.
    func testKittyPNGDimensionsAreBoundedBeforeDecode() {
        func pngHeader(width: UInt32, height: UInt32) -> [UInt8] {
            func bytes(_ value: UInt32) -> [UInt8] {
                [UInt8(value >> 24), UInt8(truncatingIfNeeded: value >> 16), UInt8(truncatingIfNeeded: value >> 8), UInt8(truncatingIfNeeded: value)]
            }
            return [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13] + Array("IHDR".utf8) + bytes(width) + bytes(height)
        }

        let valid = KittySystem.pngDimensions(pngHeader(width: 1, height: 1))
        XCTAssertEqual(valid?.width, 1)
        XCTAssertEqual(valid?.height, 1)
        XCTAssertNil(KittySystem.pngDimensions(pngHeader(width: 0, height: 1)))
        XCTAssertNil(KittySystem.pngDimensions(pngHeader(width: KittyError.maxDimension + 1, height: 1)))
        XCTAssertNil(KittySystem.pngDimensions(pngHeader(width: KittyError.maxDimension, height: KittyError.maxDimension + 1)))
        XCTAssertNil(KittySystem.pngDimensions(pngHeader(width: 3_000, height: 3_000)), "Decoded RGBA bytes have their own lower ceiling")
        let tinyPNG = Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")!
        let decoded = KittySystem.decodePNG(Array(tinyPNG))
        XCTAssertEqual(decoded?.width, 1)
        XCTAssertEqual(decoded?.height, 1)
        XCTAssertEqual(decoded?.rgba.count, 4)
    }

    /// Link matching shares one retry budget across every start position, so an attacker cannot
    /// force exponential backtracking by printing a pathological URL-shaped line.
    func testLinkRegexStopsAtItsRetryBudget() throws {
        let regex = try XCTUnwrap(Regex(urlRegex))
        let input = Array(("http://" + String(repeating: ",", count: 24) + " ").unicodeScalars.map(\.value))
        let result = regex.searchForTest(input, retryLimit: 1_000)
        XCTAssertNil(result.match)
        XCTAssertTrue(result.exhausted)
    }

    /// Nullable custom link expressions must make progress and must not create an invalid
    /// end-before-start selection while the pointer moves on the main actor.
    func testNullableLinkRegexDoesNotHangOrCrashHover() throws {
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        session.surface.config.links = [(try XCTUnwrap(Regex("a*")), nil)]
        session.locked { Array("abc".utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        let size = session.surface.size
        session.surface.mousePos(x: Double(size.padding.left + 2 * size.cell.width + 1),
                                 y: Double(size.padding.top + 1), mods: [])
        XCTAssertTrue(session.surface.drawLinks().isEmpty)
    }

    /// Terminal-controlled history can contain millions of overlapping occurrences; search keeps
    /// a useful recent result set without retaining one Match (and byte map) for every occurrence.
    func testSearchCapsOverlappingMatches() throws {
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: 1, machine: System.machine.launch)
        session.locked { Array(String(repeating: "a", count: 20_000).utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
        var search = TerminalSearch(Array("a".utf8))
        search.feed(session.surface.terminal, dirty: true)
        search.run(session.surface.terminal)
        XCTAssertEqual(search.total, 10_000)
        search.free(session.surface.terminal)
    }

    /// A terminal's frames get a new display link when its view moves to another display and when
    /// the displays wake (a link whose display went away can stay silent); not for the same display.
    func testDisplayChangesAndWakeRelinkTheFrames() throws {
        let backend = try XCTUnwrap(SwiftBackend(config: SwiftEngine.parse("", dark: true),
                                                 renderer: NSView(frame: NSRect(x: 0, y: 0, width: 200, height: 100)), scale: 1))
        defer { AppReplay.retire { backend.close() } }
        backend.setDisplayID(1)
        backend.setDisplayID(1)
        XCTAssertEqual(backend.session.relinks, 0, "The first display, and the same one again, keep the link")
        backend.setDisplayID(2)
        XCTAssertEqual(backend.session.relinks, 1, "Another display relinks")
        backend.relink()
        XCTAssertEqual(backend.session.relinks, 2, "Woken displays relink, even on the same display")
    }

    /// A view leaving its window invalidates its display link (AppKit does). The render thread
    /// outlives it: once the view is back in a window, relink() draws again.
    func testFramesDrawAgainAfterTheViewRejoinsAWindow() async throws {
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 400, height: 200), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let content = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        let view = NSView(frame: content.bounds)
        content.addSubview(view)
        window.contentView = content
        window.orderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        let scale = window.backingScaleFactor
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: scale, machine: System.machine.launch)
        defer { AppReplay.retire { session.close() } }
        session.host(in: view)
        session.setSize(width: Int(400 * scale), height: Int(200 * scale))
        func draws() async throws -> Bool {
            let before = session.drawnFrames
            session.refresh()
            let deadline = ContinuousClock.now + .milliseconds(500)
            while ContinuousClock.now < deadline {
                if session.drawnFrames > before { return true }
                try await Task.sleep(for: .milliseconds(10))
            }
            return false
        }
        guard try await draws() else { throw XCTSkip("No display link fires here (no awake display)") }
        // Idle: a refresh with nothing to draw pauses the link, so the next request wakes the
        // render thread, which then finds its link gone with the view.
        try await Task.sleep(for: .milliseconds(100))
        view.removeFromSuperview()
        session.setVisible(false)
        session.setVisible(true)
        try await Task.sleep(for: .milliseconds(100))
        content.addSubview(view)
        session.relink()
        let drew = try await draws()
        XCTAssertTrue(drew, "The remounted view's frames draw again")
    }

    /// A program printing on its own draws at the session's output pace, not at every refresh; without a pace it
    /// draws at the display's rate.
    func testOutputAloneDrawsAtItsPace() async throws {
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 400, height: 200), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        window.contentView = view
        window.orderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil; window.close() }
        let fps = window.screen?.maximumFramesPerSecond ?? 60
        guard fps >= 50 else { throw XCTSkip("A display slower than 50 Hz shows no pace below it") }
        func rate(pace: Int) async throws -> Double? {
            let scale = window.backingScaleFactor
            let session = try Session(config: SwiftEngine.parse("", dark: true), scale: scale, machine: System.machine.launch)
            defer { session.close() }
            session.outputFramesPerSecond = pace
            session.host(in: view)
            session.setSize(width: Int(400 * scale), height: Int(200 * scale))
            // About 200 lines a second for 3 s: a change at every refresh.
            let feeder = Task { @MainActor in
                for i in 0..<600 {
                    guard !Task.isCancelled else { break }
                    session.locked { Array("line \(i)\r\n".utf8).withUnsafeBufferPointer { session.surface.feed($0) } }
                    session.pump(urgent: false)
                    try? await Task.sleep(for: .milliseconds(5))
                }
            }
            defer { feeder.cancel() }
            // Past the input window of the host's own setup (FrameDemand.inputWindow).
            try await Task.sleep(for: .milliseconds(600))
            let before = session.drawnFrames, start = ContinuousClock.now
            try await Task.sleep(for: .seconds(1))
            let frames = session.drawnFrames - before
            guard frames > 0 else { return nil }
            return Double(frames) / Self.seconds(start.duration(to: .now))
        }
        guard let paced = try await rate(pace: 30), let free = try await rate(pace: 0) else {
            throw XCTSkip("No display link fires here (no awake display)")
        }
        XCTAssertLessThanOrEqual(paced, 36, "Output alone draws at most its pace (\(paced) frames a second)")
        XCTAssertGreaterThan(free, paced * 1.4, "Unpaced output draws at the display's rate (\(free) against \(paced))")
    }

    private static func seconds(_ duration: Duration) -> Double {
        Double(duration.components.seconds) + Double(duration.components.attoseconds) / 1e18
    }

    /// A display link that fell silent while its frames believed it ran (its display went away)
    /// draws nothing for later changes, so the tab freezes until a resize; relink() draws again.
    func testRelinkRevivesASilentDisplayLink() async throws {
        let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 400, height: 200), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 200))
        window.contentView = view
        window.orderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        let scale = window.backingScaleFactor
        let session = try Session(config: SwiftEngine.parse("", dark: true), scale: scale, machine: System.machine.launch)
        defer { AppReplay.retire { session.close() } }
        session.host(in: view)
        session.setSize(width: Int(400 * scale), height: Int(200 * scale))
        func draws() async throws -> Bool {
            let before = session.drawnFrames
            session.refresh()
            let deadline = ContinuousClock.now + .milliseconds(500)
            while ContinuousClock.now < deadline {
                if session.drawnFrames > before { return true }
                try await Task.sleep(for: .milliseconds(10))
            }
            return false
        }
        guard try await draws() else { throw XCTSkip("No display link fires here (no awake display)") }
        session.stallFrames()
        try await Task.sleep(for: .milliseconds(100))
        let stalled = try await draws()
        XCTAssertFalse(stalled, "A silent link draws nothing, however often frames are requested")
        session.relink()
        let relinked = try await draws()
        XCTAssertTrue(relinked, "The relinked frames draw again")
    }

    /// The terminal libraries are compiled optimized in every configuration, Debug too:
    /// unoptimized they drain output 18-80x slower.
    func testTerminalLibrariesAreOptimized() {
        XCTAssertEqual([Term.optimized, TermApple.optimized], [true, true])
    }
}
