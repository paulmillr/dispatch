import DispatchWire
import CryptoKit
import XCTest
@_spi(Test) import Term
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// Helper values drawn into a surface (MobileDrawing): what the terminal holds reads back as the pane wrote it.
final class MobileDrawingTests: XCTestCase {
    private func surface() -> Surface {
        let t = Terminal(TerminalOptions(cols: 8, rows: 4))
        let s = Surface(terminal: t, options: HandlerOptions(), size: RenderSize(screen: (80, 80), cell: (10, 20)),
                        now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
        // As the app's pane terminal (Pane.swift): rows are drawn where the state has them.
        s.stream.handler.setMode(Mode("wraparound"), false)
        return s
    }

    private func line(_ text: String, wrapped: Bool = false) -> Api.PtyLine {
        Api.PtyLine(cols: 8, wrapped: wrapped, text: Array(text.utf8), attrs: [Api.PtyAttr()], runs: [Api.PtyRun(length: UInt16(text.utf8.count))])
    }

    private func text(_ s: Surface, _ tag: PointTag) -> String { String(decoding: s.readText(tag), as: UTF8.self) }

    /// A line that goes on in the next row (PtyLine.wrapped) reads back as one line, on the screen and in the pushed
    /// history, as a terminal keeps a soft wrap (copy, find and selection read it whole). A full-width row that does not
    /// go on stays its own line, and the rows after it are where the state has them (the last column's pending wrap
    /// moves nothing). Drawing never scrolls the screen; the cursor is where the state puts it.
    func testWrappedLinesReadBackWholeAndFullRowsEndTheirLine() {
        let lines = [line("AAAAAAAA", wrapped: true), line("aa"), line("BBBBBBBB"), line("bb")]
        let screen = surface()
        MobileDrawing.draw(Api.PtyState(cursor: Api.PtyCursor(x: 2, y: 3), lines: lines), on: screen)
        let cursor = screen.terminal.view.primary.view.cursor
        let pushed = surface()
        MobileDrawing.push(lines, on: pushed)
        MobileDrawing.draw(Api.PtyState(lines: [line("cc")]), on: pushed)
        XCTAssertEqual([text(screen, .screen), text(screen, .history), "\(cursor.x),\(cursor.y)", text(pushed, .history), text(pushed, .active)],
                       ["AAAAAAAAaa\nBBBBBBBB\nbb", "", "2,3", "AAAAAAAAaa\nBBBBBBBB\nbb", "cc"])
    }

    /// Synced images use the renderer's existing placement/pixel path, including crop and z. Repainting cells does
    /// not re-decode or re-upload the immutable blob, and removing a placement removes its painting resources.
    func testSyncedImagesKeepTheirPixelsAcrossTextFramesAndDropRemovedPlacements() {
        let screen = surface(), bytes = Data([255, 0, 0, 255, 0, 255, 0, 255])
        // Its pixel size, as the renderer's resize gives the app's pane terminal (StreamHandler `.resize`): a placement
        // sized in cells has none without it, and draws nothing.
        screen.terminal.resize(cols: 8, rows: 4, cellWidth: 10, cellHeight: 20)
        let hash = Data(SHA256.hash(data: bytes))
        let image = Api.PtyImage(hash: Array(hash), format: .rgba, width: 2, height: 1, size: UInt32(bytes.count), column: 2, row: 1,
                                 offsetX: 3, offsetY: 4, crop: .init(x: 1, width: 1, height: 1), cols: 2, rows: 1, z: 7, imageId: 5, placementId: 8)
        var state = Api.PtyState(images: [image]), resources = MobileDrawing.Images()
        MobileDrawing.draw(state, on: screen)
        resources.draw(state.images, blobs: [hash: bytes], on: screen)
        let generation = screen.terminal.view.primary.images.images[5]?.generation
        var drawn = ImageDraws()
        screen.terminal.imageDraws(&drawn, cellWidth: 10, cellHeight: 20)
        XCTAssertEqual(drawn.draws.count, 1)
        XCTAssertEqual(drawn.draws.first?.sourceX, 1)
        XCTAssertEqual(drawn.draws.first?.z, 7)
        XCTAssertEqual(drawn.images[5]?.rgba, Array(bytes))
        state.lines = [line("new text")]
        MobileDrawing.draw(state, on: screen)
        resources.draw(state.images, blobs: [:], on: screen)
        XCTAssertEqual(screen.terminal.view.primary.images.images[5]?.generation, generation, "The decoded/GPU content stays")
        state.images = []
        resources.draw(state.images, blobs: [:], on: screen)
        XCTAssertTrue(screen.terminal.view.primary.images.images.isEmpty)
        XCTAssertTrue(screen.terminal.view.primary.images.placements.isEmpty)
    }
}
