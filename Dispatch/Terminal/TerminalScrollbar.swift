import AppKit

/// AppKit owns knob dragging, page clicks, and accessibility. A transparent track
/// overlays the terminal's right padding without changing its cell grid.
@MainActor
final class TerminalScrollbar: NSScroller {
    var changed: ((UInt64) -> Void)?
    private(set) var state = TerminalScrollState()
    private var dragging = false
    private var thumbColor = NSColor.white

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: 14, height: 100))
        scrollerStyle = .legacy
        target = self
        action = #selector(scrolled)
        isContinuous = true
        isHidden = true
        setAccessibilityLabel("Terminal scrollback")
        setAccessibilityIdentifier("terminal-scrollback")
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unsupported") }
    override var isOpaque: Bool { false }
    override var acceptsFirstResponder: Bool { false }

    func setBackground(r: UInt8, g: UInt8, b: UInt8) {
        let luminance = 0.2126 * Double(r) + 0.7152 * Double(g) + 0.0722 * Double(b)
        thumbColor = luminance < 128 ? .white : .black
        needsDisplay = true
    }

    func update(_ state: TerminalScrollState) {
        self.state = state
        isHidden = !state.canScroll
        isEnabled = state.canScroll
        knobProportion = CGFloat(state.proportion)
        if !dragging { doubleValue = state.fraction }
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard state.canScroll else { return }
        thumbColor.withAlphaComponent(dragging ? 0.65 : 0.4).setFill()
        let knob = rect(for: .knob).insetBy(dx: 4, dy: 1)
        NSBezierPath(roundedRect: knob, xRadius: 3, yRadius: 3).fill()
    }

    override func mouseDown(with event: NSEvent) {
        dragging = true
        needsDisplay = true
        defer { dragging = false; update(state) }
        super.mouseDown(with: event)
    }

    // A wheel over the thumb still belongs to the terminal/backend.
    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }

    @objc private func scrolled() {
        guard state.canScroll else { return }
        var row = state.row(at: doubleValue)
        switch hitPart {
        case .decrementLine: row = state.offset > 0 ? state.offset - 1 : 0
        case .incrementLine: row = state.offset + min(1, state.maximum - state.offset)
        case .decrementPage: row = state.offset - min(state.offset, max(1, state.visible - 1))
        case .incrementPage: row = state.offset + min(state.maximum - state.offset, max(1, state.visible - 1))
        default: break
        }
        guard row != state.offset else { return }
        state = TerminalScrollState(total: state.total, offset: row, visible: state.visible)
        doubleValue = state.fraction
        changed?(row)
    }
}
