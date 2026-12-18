import DispatchWire
import Foundation
import Term

/// Whole helper values drawn into a surface, shared by the Mac and iPhone. No byte stream is parsed.
enum MobileDrawing {
  static func mods(_ m: Mods) -> Api.PtyMods {
    Api.PtyMods(shift: m.contains(.shift), ctrl: m.contains(.ctrl), alt: m.contains(.alt), command: m.contains(.super), capsLock: m.contains(.capsLock),
                numLock: m.contains(.numLock), shiftRight: m.contains(.shiftRight), ctrlRight: m.contains(.ctrlRight), altRight: m.contains(.altRight),
                commandRight: m.contains(.superRight))
  }

  static func key(_ code: UInt32, text: String, unshifted: UInt32) -> Api.PtyKey? {
    let named: [Term.Key] = [.enter, .tab, .backspace, .escape, .insert, .delete, .home, .end, .pageUp, .pageDown, .arrowUp, .arrowDown, .arrowLeft,
                        .arrowRight, .help, .contextMenu, .capsLock, .numLock, .scrollLock, .printScreen, .pause, .shiftLeft, .shiftRight,
                        .controlLeft, .controlRight, .altLeft, .altRight, .metaLeft, .metaRight]
    let pads: [Term.Key] = [.numpadDecimal, .numpadDivide, .numpadMultiply, .numpadSubtract, .numpadAdd, .numpadEnter, .numpadEqual, .numpadSeparator,
                       .numpadUp, .numpadDown, .numpadLeft, .numpadRight, .numpadBegin, .numpadHome, .numpadEnd, .numpadInsert, .numpadDelete,
                       .numpadPageUp, .numpadPageDown]
    let digits: [Term.Key] = [.numpad0, .numpad1, .numpad2, .numpad3, .numpad4, .numpad5, .numpad6, .numpad7, .numpad8, .numpad9]
    let functions: [Term.Key] = [.f1, .f2, .f3, .f4, .f5, .f6, .f7, .f8, .f9, .f10, .f11, .f12, .f13, .f14, .f15, .f16, .f17, .f18, .f19, .f20, .f21,
                            .f22, .f23, .f24, .f25]
    let k = Term.Key(macKeycode: code)
    if let i = named.firstIndex(of: k) { return .named(Api.PtyNamed(rawValue: UInt16(i))) }
    if let i = pads.firstIndex(of: k) { return .pad(Api.PtyPad(rawValue: UInt16(i))) }
    if let i = digits.firstIndex(of: k) { return .digit(UInt8(i)) }
    if let i = functions.firstIndex(of: k) { return .f(UInt8(i + 1)) }
    if let point = (unshifted == 0 ? nil : unshifted) ?? k.codepoint ?? text.unicodeScalars.first?.value { return .char(point) }
    return nil
  }

  /// The viewer's `pty.settings` from `config`: colors, image and scrollback limits, checksums, and platform options.
  /// When `alt` is nil, maps `config.optionAsAlt` (Mac); pass an explicit value (e.g. `.both` on iPhone) to override.
  static func settings(
    _ config: Config,
    object: UInt32 = 0,
    cell: (width: Int, height: Int) = (0, 0),
    dark: Bool,
    alt: Api.PtyAlt? = nil
  ) -> Api.PtySettingsParams {
    let rgb = { (c: RGB) in Api.PtyRgb(red: c.r, green: c.g, blue: c.b) }
    let resolvedAlt: Api.PtyAlt
    if let alt {
      resolvedAlt = alt
    } else {
      resolvedAlt = switch config.optionAsAlt ?? .false {
      case .false: .none
      case .true: .both
      case .left: .left
      case .right: .right
      }
    }
    let cursor: Api.PtyRgb? = if case .color(let color)? = config.cursorColor { rgb(color) } else { nil }
    return Api.PtySettingsParams(
      object: object,
      foreground: rgb(config.foreground),
      background: rgb(config.background),
      cursor: cursor,
      palette: config.palette.map(rgb),
      dark: dark,
      images: config.imageStorageLimitBytes > 0,
      macos: true,
      alt: resolvedAlt,
      cellWidth: UInt16(clamping: cell.width),
      cellHeight: UInt16(clamping: cell.height),
      scrollbackLimits: .init(
        bytes: config.scrollbackLimitBytes.map { UInt64(clamping: $0) },
        lines: config.scrollbackLimitLines.map { UInt64(clamping: $0) }
      ),
      checksumEnabled: config.checksumReports,
      imageStorageLimit: UInt64(clamping: config.imageStorageLimitBytes)
    )
  }

  /// Whether pasting `data` cannot run anything by itself (`Surface.paste`'s rule): with bracketed paste on, it holds
  /// no end marker (`ESC [ 201 ~`); off, no line breaks or unsafe control sequences either (`Paste.isSafe`).
  static func pasteIsSafe(_ data: [UInt8], bracketed: Bool) -> Bool {
    bracketed ? data.firstRange(of: Array("\u{1B}[201~".utf8)) == nil : Paste.isSafe(data)
  }

  static func pasteIsSafe(_ text: String, bracketed: Bool) -> Bool {
    pasteIsSafe(Array(text.utf8), bracketed: bracketed)
  }

  /// Reads a pane view's kitty image blobs through `blobs`, wrapped in `AppReplay` admission and diagnostic logging;
  /// nil if replay refused admission. Cancelling the returned task cancels the in-flight read.
  static func loadImages(
    _ images: [Api.PtyImage],
    from blobs: PtyImageBlobs,
    route: UInt64,
    view: AppHelper.Objects.Key,
    loaded: @escaping @Sendable ([Data: Data]) -> Void
  ) -> Task<Void, Never>? {
    let admitted: Bool
    do { admitted = try AppReplay.request() }
    catch { diagnostic("Image read was not admitted: \(String(describing: error))"); return nil }
    return Task {
      defer { AppReplay.complete(admitted) }
      do {
        try await blobs.read(images, route: route, view: view, loaded: loaded)
      } catch is CancellationError {} catch {
        diagnostic("Image read failed: \(String(describing: error))")
      }
    }
  }

  /// The largest history row number a state may name: far past any real scrollback, and small enough that the
  /// views' sums of rows and offsets never overflow.
  static let rowLimit: UInt64 = 1 << 62

  /// Whether a pane's state is one the views can draw, checked once as it arrives (a host's helper may send any
  /// in-range number): history bounds and top within `rowLimit`, the cursor inside the grid. One that is not is
  /// dropped; the pane keeps the state it showed.
  static func admits(_ state: Api.PtyState) -> Bool {
    state.historyStart <= rowLimit && state.historyEnd <= rowLimit && (state.top ?? 0) <= rowLimit
      && state.cursor.map { $0.y < state.rows && $0.x <= state.cols } != false
  }

  /// Whether a pushed history block's rows are numbered within `rowLimit`, its start not after its end.
  static func admits(_ history: Api.PtyHistory) -> Bool {
    history.range.start <= history.range.end && history.range.end <= rowLimit
  }

  /// The pane's state into the terminal the renderer draws, through its own operations: rows where the state has
  /// them, each cell's text with its attributes, the cursor. Nothing is parsed.
  static func draw(_ state: Api.PtyState, on surface: Surface) {
    let t = surface.terminal
    t.setAttribute(.unset)
    // Cleared from the top row down (ED 0): ED 2 would also delete the images the state still shows, and their pixels.
    t.setCursorPos(1, 1)
    t.eraseDisplay(.below, protected: false)
    write(state.lines.prefix(t.grid.rows), on: surface)
    place(state, on: surface)
    surface.stream.handler.setMode(Mode("reverse_colors"), state.flags.reverse)
  }

  /// What a surface last got from `draw(_:on:over:)`: its rows as drawn and what a row diff relies on besides. Whoever
  /// changes the surface's rows outside it (history pushed, the screen scrolled or cleared) drops it, and the next draw
  /// is whole.
  struct Drawn {
    fileprivate var lines: [Api.PtyLine]
    fileprivate var cols: Int, rows: Int
    fileprivate var reverse: Bool
    fileprivate var images: [Api.PtyImage]
  }

  /// The state drawn over what the surface showed (`drawn`, the last draw's), row by row: the rows one line wraps across
  /// (in what was drawn or in the state) are erased and written again only when one of them changed, rows past the
  /// state's lines are erased, the cursor is placed. Whole (`draw(_:on:)`) when there is no `drawn` or it no longer matches (another grid, colours reversed,
  /// other images). `drawn` becomes what was drawn. Returns whether the draw was whole (only its rows are marked for the
  /// renderer otherwise).
  @discardableResult
  static func draw(_ state: Api.PtyState, on surface: Surface, over drawn: inout Drawn?) -> Bool {
    let t = surface.terminal, lines = Array(state.lines.prefix(t.grid.rows))
    let next = Drawn(lines: lines, cols: t.grid.cols, rows: t.grid.rows, reverse: state.flags.reverse, images: state.images)
    defer { drawn = next }
    guard let last = drawn, last.cols == next.cols, last.rows == next.rows, last.reverse == next.reverse, last.images == next.images else {
      draw(state, on: surface)
      return true
    }
    // Rows go together while either the drawn line or the new one wraps from one into the next: erasing a row ends the
    // soft wrap into the next, and a wrap is only made by writing on into the next row.
    let count = max(lines.count, last.lines.count)
    let continues = { (row: Int) in row < lines.count && lines[row - 1].wrapped || row < last.lines.count && last.lines[row - 1].wrapped }
    var start = 0
    while start < count {
      var end = start
      while end + 1 < count, continues(end + 1) { end += 1 }
      if (start...end).contains(where: { $0 >= lines.count || $0 >= last.lines.count || lines[$0] != last.lines[$0] }) {
        t.setAttribute(.unset)
        for row in start...end {
          t.setCursorPos(row + 1, 1)
          t.eraseLine(.complete, protected: false)
        }
        if start < lines.count {
          t.setCursorPos(start + 1, 1)
          write(lines[start...min(end, lines.count - 1)], on: surface)
        }
      }
      start = end + 1
    }
    // The colours are as they were: setting them again would make the renderer redraw every row.
    place(state, on: surface)
    return false
  }

  /// The state's cursor and its visibility.
  private static func place(_ state: Api.PtyState, on surface: Surface) {
    let t = surface.terminal
    if let cursor = state.cursor {
      t.setCursorPos(Int(cursor.y) + 1, Int(cursor.x) + 1)
      let style: CursorStyle = switch cursor.shape.rawValue {
      case 1: cursor.blink ? .blinkingUnderline : .steadyUnderline
      case 2: cursor.blink ? .blinkingBar : .steadyBar
      default: cursor.blink ? .blinkingBlock : .steadyBlock
      }
      t.setCursorStyle(style)
    }
    surface.stream.handler.setMode(Mode("cursor_visible"), state.cursor != nil)
  }

  /// The images a view's state shows (PtyState.images), each decoded once from its bytes (`FilesLink.image`) and
  /// painted where the state places it (`Terminal.projectImages`: the renderer's placements, no graphics command runs),
  /// within the terminal's image budget (image-storage-limit; 0: none). Shared by the Mac and iPhone.
  struct Images {
    private struct Key: Hashable {
      let hash: Data, id: UInt32, format: UInt16, width: UInt32, height: UInt32, zlib: Bool
      init(_ image: Api.PtyImage) {
        (hash, id, format, width, height, zlib) = (Data(image.hash), image.imageId, image.format.rawValue, image.width, image.height, image.zlib)
      }
    }
    private var decoded: [Key: KittyImage] = [:]
    private var rejected: Set<Key> = []
    private var version: UInt64 = 0
    private var limit = 0

    mutating func draw(_ images: [Api.PtyImage], blobs: [Data: Data], on surface: Surface) {
      let budget = surface.terminal.imageStorageLimit
      if budget != limit { rejected.removeAll(); limit = budget }
      guard budget > 0 else {
        decoded.removeAll(); rejected.removeAll()
        surface.terminal.projectImages([])
        return
      }
      let keys = Set(images.map(Key.init))
      decoded = decoded.filter { keys.contains($0.key) }
      rejected.formIntersection(keys)
      var used = decoded.values.reduce(0) { $0 + $1.data.count }
      if used > budget { decoded.removeAll(); used = 0 }
      var placements: [KittyImagePlacement] = []
      for image in images.prefix(ImageStorage.maxPlacements) {
        let key = Key(image)
        if decoded[key] == nil, !rejected.contains(key), let bytes = blobs[key.hash] {
          let format: KittyFormat
          switch image.format {
          case .rgb: format = .rgb
          case .rgba: format = .rgba
          case .png: format = .png
          default: rejected.insert(key); continue
          }
          version &+= 1
          do {
            let content = try surface.terminal.image(id: image.imageId, format: format, width: image.width, height: image.height,
                                                     zlib: image.zlib, bytes: Array(bytes), version: version)
            guard content.data.count <= budget - used else { rejected.insert(key); continue }
            decoded[key] = content
            used += content.data.count
          } catch { rejected.insert(key) }
        }
        guard let content = decoded[key] else { continue }
        var placement = KittyImagePlacement(image: content, column: Int(image.column), row: Int(image.row))
        (placement.id, placement.virtual, placement.xOffset, placement.yOffset) = (image.placementId, image.virtual, image.offsetX, image.offsetY)
        (placement.sourceX, placement.sourceY, placement.sourceWidth, placement.sourceHeight) =
          (image.crop.x, image.crop.y, image.crop.width, image.crop.height)
        (placement.columns, placement.rows, placement.z) = (image.cols, image.rows, image.z)
        placements.append(placement)
      }
      surface.terminal.projectImages(placements)
    }
  }

  /// History rows, oldest first, into the terminal's own scrollback: written from the cleared screen's top row, those
  /// past its bottom scrolling into the scrollback as they come, then the rest scrolled off it. The screen is left
  /// cleared (`draw` draws it).
  static func push(_ lines: [Api.PtyLine], on surface: Surface) {
    let t = surface.terminal
    t.setAttribute(.unset)
    t.setCursorPos(1, 1)
    t.eraseDisplay(.below, protected: false)
    write(lines, on: surface)
    t.scrollUp(min(lines.count, t.grid.rows))
  }

  /// Lines from the cursor's row on, one row each, as a terminal writes them: a line that goes on in the next row
  /// (`wrapped`) continues there through the terminal's own wrap, which marks the soft wrap (copy, find and selection read
  /// the rows as one line); any other ends with its row (a carriage return and a line feed, which scrolls at the bottom).
  /// Wraparound is on only for a continuation's first cell, so no other cell (a full last column, a wide character past
  /// it) moves the cursor on. Each run with its attributes; cells past the view's columns are not drawn.
  private static func write(_ lines: some Collection<Api.PtyLine>, on surface: Surface) {
    let t = surface.terminal, cols = t.grid.cols, wrap = Mode("wraparound")
    var previous: Api.PtyLine?
    for line in lines {
      let continues = previous?.wrapped == true
      if previous != nil, !continues { t.carriageReturn(); t.index() }
      previous = line
      var text = Text(bytes: line.text), x = 0, first = continues
      if first { surface.stream.handler.setMode(wrap, true) }
      for run in line.runs {
        let attr = Int(run.attr), end = x + Int(run.length)
        Self.attribute(line.attrs.indices.contains(attr) ? line.attrs[attr] : Api.PtyAttr(), on: t)
        while x < end, x < cols {
          x += Self.cell(&text, on: t)
          if first { surface.stream.handler.setMode(wrap, false); first = false }
        }
        if x >= cols { break }
      }
      if first {
        surface.stream.handler.setMode(wrap, false)
        // A continuation with no cells (the rest of its line erased): nothing wrapped into its row, so the cursor is
        // still on the row before. It goes to this line's row, which the next line's starts after.
        t.carriageReturn()
        t.index()
      }
      t.setAttribute(.unset)
    }
  }

  /// One cell of a line's text (term's per cell markers): how many cells it took.
  private static func cell(_ text: inout Text, on t: Terminal) -> Int {
    guard let marker = text.byte() else { return 1 }
    switch marker {
    case 0:
      t.eraseChars(1)
      t.cursorRight(1)
      return 1
    case 3:
      t.cursorRight(1)
      return 1
    case 1, 4:
      let length = text.length()
      for point in String(decoding: text.take(length), as: UTF8.self).unicodeScalars { t.print(point.value) }
      return marker == 4 ? 2 : 1
    case 2, 5:
      let first = text.byte() ?? 0x20
      t.print(text.point(first))
      return marker == 2 ? 2 : 1
    default:
      t.print(text.point(marker))
      return 1
    }
  }

  private static func attribute(_ a: Api.PtyAttr, on t: Terminal) {
    t.setAttribute(.unset)
    let style = a.style
    if style.bold { t.setAttribute(.bold) }
    if style.faint { t.setAttribute(.faint) }
    if style.italic { t.setAttribute(.italic) }
    if style.blink { t.setAttribute(.blink) }
    if style.inverse { t.setAttribute(.inverse) }
    if style.invisible { t.setAttribute(.invisible) }
    if style.strike { t.setAttribute(.strikethrough) }
    if style.overline { t.setAttribute(.overline) }
    if a.underline.rawValue != 0, let underline = Underline(rawValue: a.underline.rawValue) { t.setAttribute(.underline(underline)) }
    switch a.fg {
    case .index(let i): t.setAttribute(.fg256(i))
    case .rgb(let c): t.setAttribute(.directColorFg(RGB(r: c.red, g: c.green, b: c.blue)))
    default: break
    }
    switch a.bg {
    case .index(let i): t.setAttribute(.bg256(i))
    case .rgb(let c): t.setAttribute(.directColorBg(RGB(r: c.red, g: c.green, b: c.blue)))
    default: break
    }
    switch a.underlineColor {
    case .index(let i): t.setAttribute(.underlineColor256(i))
    case .rgb(let c): t.setAttribute(.underlineColor(RGB(r: c.red, g: c.green, b: c.blue)))
    default: break
    }
  }

  /// A line's text bytes, read as term writes them (term/src/wire.rs encode_text).
  struct Text {
    let bytes: [UInt8]
    var at = 0

    mutating func byte() -> UInt8? {
      guard at < bytes.count else { return nil }
      defer { at += 1 }
      return bytes[at]
    }

    mutating func take(_ count: Int) -> ArraySlice<UInt8> {
      let end = at + min(max(count, 0), bytes.count - at)
      defer { at = end }
      return bytes[at..<end]
    }

    /// A cluster's length: term's LEB128.
    mutating func length() -> Int {
      var value = 0
      for shift in stride(from: 0, to: 63, by: 7) {
        guard let byte = byte() else { break }
        value |= Int(byte & 0x7f) << shift
        if byte < 0x80 { break }
      }
      // A length past the line's bytes (up to 63 bits) only takes what is there.
      return max(value, 0)
    }

    /// A code point whose UTF-8 starts with `first`; U+FFFD for a malformed one (as decoding it into a String gives).
    mutating func point(_ first: UInt8) -> UInt32 {
      guard first >= 0x80 else { return UInt32(first) }
      var bytes = Bytes(first: first, rest: take(first < 0xe0 ? 1 : first < 0xf0 ? 2 : 3).makeIterator())
      var parser = Swift.Unicode.UTF8.ForwardParser()
      guard case .valid(let encoded) = parser.parseScalar(from: &bytes) else { return 0xfffd }
      return Swift.Unicode.UTF8.decode(encoded).value
    }

    /// `first`, then `rest`: a code point's bytes, read without copying them.
    private struct Bytes: IteratorProtocol {
      var first: UInt8?
      var rest: ArraySlice<UInt8>.Iterator
      mutating func next() -> UInt8? {
        if let byte = first { first = nil; return byte }
        return rest.next()
      }
    }
  }
}
