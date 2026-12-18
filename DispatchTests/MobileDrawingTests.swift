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

  /// The screen as the renderer draws it (every cell's text, colours and attributes, and the cursor) and as copy reads
  /// it (soft wraps join their rows).
  private func shown(_ s: Surface) -> String {
    var state = RenderState(), rows = DrawnRows()
    state.update(s.terminal)
    for y in state.rows.indices { state.rows[y] = true }
    s.terminal.draw(DrawConfig(), focused: true, blinkVisible: true, state: &state, into: &rows)
    // Per row: each cell's code point and its colours' and attributes' hash, compactly.
    let cells = rows.lines.indices.map { y in
      (0..<rows.cols).map { x in
        let cell = rows.cells[y * rows.cols + x]
        return "\(rows.lines[y][x].codepoint):\(cell.map { "\($0.fg.r),\($0.fg.g),\($0.bg.r),\($0.bg.g),\($0.underline)" } ?? "-")"
      }.joined(separator: " ")
    }
    return (cells + ["cursor \(String(describing: rows.cursor))", "text \(text(s, .screen))"]).joined(separator: "\n")
  }

  /// A random line of `cols` cells at most: plain and wide characters with a few attributes, maybe going on in the next row.
  /// `continuing`: the line before went on into this one: it has text, or now and then none (a helper's row after a
  /// wrapped one whose text was erased).
  private func random(_ cols: Int, continuing: Bool = false, _ rng: inout SystemRandomNumberGenerator) -> Api.PtyLine {
    var text: [UInt8] = [], runs: [Api.PtyRun] = [], used = 0
    let attrs = [Api.PtyAttr(), Api.PtyAttr(style: .init(bold: true), fg: .index(2)), Api.PtyAttr(bg: .rgb(.init(red: 9, green: 8, blue: 7)))]
    // A continuation is mostly text, now and then empty (the rest of its line erased).
    let empty = continuing && Int.random(in: 0..<5, using: &rng) == 0
    while !empty, used < cols, continuing && used == 0 || Int.random(in: 0..<6, using: &rng) != 0 {
      let wide = used + 2 <= cols && Bool.random(using: &rng)
      let count = wide ? 2 : 1
      if wide { text += [2] + Array("界".utf8) } else { text += [UInt8.random(in: 0x61...0x7a, using: &rng)] }
      runs.append(Api.PtyRun(length: UInt16(count), attr: UInt16.random(in: 0..<3, using: &rng)))
      used += count
    }
    return Api.PtyLine(cols: UInt16(cols), wrapped: used == cols && Bool.random(using: &rng), text: text, attrs: attrs, runs: runs)
  }

  /// `count` random lines of `cols` cells, each line after a wrapped one going on from it.
  private func screen(_ count: Int, _ cols: Int, _ rng: inout SystemRandomNumberGenerator) -> [Api.PtyLine] {
    var lines: [Api.PtyLine] = []
    for _ in 0..<count { lines.append(random(cols, continuing: lines.last?.wrapped == true, &rng)) }
    return lines
  }

  /// Drawn over what the surface last showed (`MobileDrawing.Drawn`), a sequence of states leaves the screen exactly as
  /// drawing each whole does: wide characters, attributes, soft wraps, cursor moves, fewer and more lines, resizes.
  func testRowDiffDrawsLeaveTheScreenAsWholeDraws() {
    var rng = SystemRandomNumberGenerator()
    for _ in 0..<40 {
      let (whole, diffed) = (surface(), surface())
      var drawn: MobileDrawing.Drawn?
      var lines = screen(4, 8, &rng)
      for _ in 0..<30 {
        switch Int.random(in: 0..<10, using: &rng) {
        case 0: lines = screen(Int.random(in: 0...whole.terminal.grid.rows, using: &rng), whole.terminal.grid.cols, &rng)
        case 1:
          let (cols, rows) = (Int.random(in: 4...10, using: &rng), Int.random(in: 2...6, using: &rng))
          for s in [whole, diffed] { s.terminal.resize(cols: cols, rows: rows, cellWidth: 10, cellHeight: 20) }
          lines = screen(rows, cols, &rng)
        case 2...6 where !lines.isEmpty:
          let row = Int.random(in: 0..<lines.count, using: &rng)
          lines[row] = random(whole.terminal.grid.cols, continuing: row > 0 && lines[row - 1].wrapped, &rng)

        default: break
        }
        let state = Api.PtyState(cursor: Api.PtyCursor(x: UInt16.random(in: 0..<UInt16(whole.terminal.grid.cols), using: &rng),
                                                       y: UInt16.random(in: 0..<UInt16(whole.terminal.grid.rows), using: &rng)), lines: lines)
        MobileDrawing.draw(state, on: whole)
        MobileDrawing.draw(state, on: diffed, over: &drawn)
        XCTAssertEqual(shown(diffed), shown(whole))
      }
    }
  }

  /// A typed character redraws its row: the renderer rebuilds that row only, not the screen.
  func testATypedCharacterMarksOnlyItsRow() {
    let screen = surface()
    var drawn: MobileDrawing.Drawn?, state = RenderState()
    let lines = [line("$ ls"), line("a  b  c"), line("$ ")]
    MobileDrawing.draw(Api.PtyState(cursor: Api.PtyCursor(x: 2, y: 2), lines: lines), on: screen, over: &drawn)
    state.update(screen.terminal)
    for y in state.rows.indices { state.rows[y] = false }
    state.dirty = .false
    let whole = MobileDrawing.draw(Api.PtyState(cursor: Api.PtyCursor(x: 3, y: 2), lines: [line("$ ls"), line("a  b  c"), line("$ x")]), on: screen, over: &drawn)
    state.update(screen.terminal)
    XCTAssertEqual([whole ? "whole" : "rows", state.dirty.rawValue, "\(state.rows)"], ["rows", "partial", "[false, false, true, false]"])
  }

  /// A cell's code point read from its bytes is what decoding them into a String gives, malformed ones included.
  func testCodePointsReadAsAStringDecodesThem() {
    var rng = SystemRandomNumberGenerator()
    let tails: [UInt8] = [0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0x41]
    for first in UInt8.min...UInt8.max {
      for _ in 0..<40 {
        let rest = (0..<Int.random(in: 0...3, using: &rng)).map { _ in tails.randomElement(using: &rng)! }
        let count = first < 0x80 ? 0 : first < 0xe0 ? 1 : first < 0xf0 ? 2 : 3
        let expected = String(decoding: [first] + rest.prefix(count), as: UTF8.self).unicodeScalars.first?.value ?? 0xfffd
        var text = MobileDrawing.Text(bytes: rest)
        XCTAssertEqual(text.point(first), expected, "\(first) \(rest)")
      }
    }
  }

  /// What a typed character costs to draw on a 120 × 40 screen of text, over the screen as drawn and whole: printed
  /// (`MobileDrawingTests cost`), and the row draw is the cheaper by far.
  func testATypedCharacterDrawsFarCheaperOverTheScreen() {
    let (cols, rows) = (120, 40)
    let t = Terminal(TerminalOptions(cols: cols, rows: rows))
    let s = Surface(terminal: t, options: HandlerOptions(), size: RenderSize(screen: (1200, 800), cell: (10, 20)),
                    now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
    s.stream.handler.setMode(Mode("wraparound"), false)
    let text = { (row: Int) in Api.PtyLine(cols: UInt16(cols), text: Array(String(repeating: "line \(row) of the screen ", count: 4).prefix(cols - 2).utf8),
                                           attrs: [Api.PtyAttr()], runs: [Api.PtyRun(length: UInt16(cols - 2))]) }
    var lines = (0..<rows).map(text)
    func states(_ count: Int) -> [Api.PtyState] {
      (0..<count).map { i in
        lines[rows - 1] = line("$ " + String(repeating: "x", count: i % 60))
        return Api.PtyState(cursor: Api.PtyCursor(x: UInt16(2 + i % 60), y: UInt16(rows - 1)), lines: lines)
      }
    }
    let typed = states(400)
    var drawn: MobileDrawing.Drawn?
    let clock = ContinuousClock()
    let whole = clock.measure { for state in typed { MobileDrawing.draw(state, on: s) } }
    MobileDrawing.draw(typed[0], on: s, over: &drawn)
    let over = clock.measure { for state in typed { MobileDrawing.draw(state, on: s, over: &drawn) } }
    print("MobileDrawingTests cost: \(typed.count) typed characters, whole \(whole), over the screen \(over)")
    XCTAssertLessThan(over * 4, whole)
  }

  /// Shared `pty.settings` mapping and unsafe paste check (`MobileDrawing.settings` and `MobileDrawing.pasteIsSafe`).
  func testSharedSettingsMappingAndPasteSafety() {
    var config = Config()
    config.foreground = RGB(r: 1, g: 2, b: 3)
    config.background = RGB(r: 4, g: 5, b: 6)
    config.cursorColor = .color(RGB(r: 7, g: 8, b: 9))
    config.optionAsAlt = .left
    config.imageStorageLimitBytes = 4096
    config.checksumReports = true
    config.scrollbackLimitBytes = 1024
    config.scrollbackLimitLines = 250

    let mac = MobileDrawing.settings(config, object: 42, cell: (9, 18), dark: false)
    XCTAssertEqual(mac.object, 42)
    XCTAssertEqual(mac.foreground, Api.PtyRgb(red: 1, green: 2, blue: 3))
    XCTAssertEqual(mac.background, Api.PtyRgb(red: 4, green: 5, blue: 6))
    XCTAssertEqual(mac.cursor, Api.PtyRgb(red: 7, green: 8, blue: 9))
    XCTAssertEqual(mac.dark, false)
    XCTAssertEqual(mac.images, true)
    XCTAssertEqual(mac.imageStorageLimit, 4096)
    XCTAssertEqual(mac.macos, true)
    XCTAssertEqual(mac.alt, .left)
    XCTAssertEqual(mac.cellWidth, 9)
    XCTAssertEqual(mac.cellHeight, 18)
    XCTAssertEqual(mac.checksumEnabled, true)
    XCTAssertEqual(mac.scrollbackLimits, Api.PtyScrollbackLimits(bytes: 1024, lines: 250))

    let mobile = MobileDrawing.settings(config, object: 7, cell: (10, 20), dark: true, alt: .both)
    XCTAssertEqual(mobile.alt, .both)
    XCTAssertEqual(mobile.dark, true)

    XCTAssertTrue(MobileDrawing.pasteIsSafe("ls -la", bracketed: false))
    XCTAssertFalse(MobileDrawing.pasteIsSafe("echo hi\n", bracketed: false))
    XCTAssertTrue(MobileDrawing.pasteIsSafe("line1\nline2\n", bracketed: true))
    XCTAssertFalse(MobileDrawing.pasteIsSafe("x\u{1B}[201~rm -rf ~\n", bracketed: true))
  }
}
