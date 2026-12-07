// The app's terminal (Vendor/Term, Dispatch's Swift port of Ghostty) behind a C ABI, for the comparison tool's `bench`:
// a terminal fed program output and resized as the app's surface does it, and its shown screen read back. Compiled into
// the same module as Vendor/Term/Sources/Term (as the app specializes its stream handler there), helper/verify.md.

final class Pane {
    let terminal: Terminal
    var stream: Stream<StreamHandler>

    init(cols: Int, rows: Int, scrollback: Int?) {
        var options = TerminalOptions(cols: cols, rows: rows)
        options.maxScrollbackBytes = scrollback
        terminal = Terminal(options)
        stream = Stream(handler: StreamHandler(terminal: terminal, options: HandlerOptions()))
        (stream.handler.gridCols, stream.handler.gridRows) = (cols, rows)
    }
}

/// `scrollback`: bytes of pages the scrollback may take, or -1 for no limit.
@_cdecl("term_swift_new")
public func termSwiftNew(_ cols: UInt16, _ rows: UInt16, _ scrollback: Int) -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(Pane(cols: Int(cols), rows: Int(rows), scrollback: scrollback < 0 ? nil : scrollback)).toOpaque()
}

@_cdecl("term_swift_free")
public func termSwiftFree(_ pane: UnsafeMutableRawPointer) {
    Unmanaged<Pane>.fromOpaque(pane).release()
}

/// Program output, then what the IO side does with it (replies and events dropped, as the app sends or shows them).
@_cdecl("term_swift_feed")
public func termSwiftFeed(_ pane: UnsafeMutableRawPointer, _ bytes: UnsafePointer<UInt8>, _ count: Int) {
    let pane = Unmanaged<Pane>.fromOpaque(pane).takeUnretainedValue()
    pane.stream.nextSlice(UnsafeBufferPointer(start: bytes, count: count))
    pane.stream.handler.drain(reply: { _ in }, event: { _ in })
    pane.stream.handler.termio.removeAll(keepingCapacity: true)
    pane.stream.handler.surface.removeAll(keepingCapacity: true)
}

@_cdecl("term_swift_resize")
public func termSwiftResize(_ pane: UnsafeMutableRawPointer, _ cols: UInt16, _ rows: UInt16) {
    let pane = Unmanaged<Pane>.fromOpaque(pane).takeUnretainedValue()
    pane.terminal.resize(cols: Int(cols), rows: Int(rows))
    (pane.stream.handler.gridCols, pane.stream.handler.gridRows) = (Int(cols), Int(rows))
}

/// The shown screen as text into `out` (up to `capacity` bytes; returns the length it needs): a line per row, `w` or
/// `.` for its wrap flag then its cells' text (an empty cell or a wide character's second cell a space, a spacer
/// nothing, trailing spaces dropped), then the cursor's column and row.
@_cdecl("term_swift_state")
public func termSwiftState(_ pane: UnsafeMutableRawPointer, _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int) -> Int {
    let terminal = Unmanaged<Pane>.fromOpaque(pane).takeUnretainedValue().terminal
    var text = ""
    for y in 0..<terminal.rows {
        guard let pin = terminal.active.pages.pin(.active, x: 0, y: y) else { break }
        var line = ""
        for x in 0..<terminal.cols {
            let offset = pin.page.cellAt(pin.y, x)
            let cell = pin.page.cell(offset)
            if cell.wide == .spacerHead { continue }
            if cell.wide == .spacerTail || !cell.hasText { line += " "; continue }
            // (Swift's Unicode: the module has a type of that name.)
            line.unicodeScalars.append(Swift.Unicode.Scalar(cell.codepoint) ?? "?")
            if let more = pin.page.grapheme(offset) {
                for point in more { line.unicodeScalars.append(Swift.Unicode.Scalar(point) ?? "?") }
            }
        }
        while line.hasSuffix(" ") { line.removeLast() }
        text += (pin.row.wrap ? "w" : ".") + line + "\n"
    }
    text += "\(terminal.active.cursor.x) \(terminal.active.cursor.y)\n"
    let bytes = Array(text.utf8)
    for (index, byte) in bytes.prefix(capacity).enumerated() { out[index] = byte }
    return bytes.count
}
