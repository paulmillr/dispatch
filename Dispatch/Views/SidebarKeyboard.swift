import AppKit
import Observation
import SwiftUI

/// Moving through the sidebar's list with the keyboard, as in a Mac source list: ↑ ↓ (Home, End, ⌥↑ ⌥↓ to the ends) move a
/// ring over the spaces and the open space's tabs, → opens a space's tabs and keeps the keyboard, ← goes from a tab to its
/// space, Return or Space opens the row and hands the keyboard to it, Esc hands it back. The ring opens nothing by
/// itself: showing each row it passes would mark its replies as read. Navigate › Focus Sidebar (⌥⌘S), ↓ in the space
/// search and, under Full Keyboard Access, Tab lead here.
@MainActor @Observable final class SidebarKeyboard {
    /// The row under the ring, a space's or a tab's id; nil while the list does not have the keyboard.
    fileprivate(set) var cursor: UUID?
    /// The open space's tabs in the order their rows stand (`SpaceTabsList`, which says so as it draws them).
    @ObservationIgnored var tabs: (space: UUID, ids: [UUID])?
    @ObservationIgnored fileprivate weak var view: SidebarKeyView?
    /// Asked for before the list was on screen (a hidden sidebar): it takes the keyboard as it appears.
    @ObservationIgnored fileprivate var requested = false
    @ObservationIgnored fileprivate var start: UUID?

    /// The list has the keyboard, or is about to: nothing else takes it (`TerminalRuntime.focusActive`).
    var holdsKeyboard: Bool { cursor != nil || requested }

    /// Gives the list the keyboard, the ring on `start`, else on the shown row.
    func focus(from start: UUID? = nil) {
        self.start = start
        requested = true
        view?.takeKeyboard()
    }

    func leave() {
        requested = false
        guard let view, view.window?.firstResponder === view else { return }
        view.released = true
        view.window?.makeFirstResponder(nil)
    }
}

/// The list's place in the responder chain, behind its rows; clicks go to them.
struct SidebarKeyArea: NSViewRepresentable {
    let keyboard: SidebarKeyboard
    /// The rows from the top, by id.
    let rows: () -> [UUID]
    let shown: () -> UUID?
    /// The space a tab's row is under; nil for a space.
    let space: (UUID) -> UUID?
    let label: (UUID) -> String
    /// Opens a row; `staying`: the list keeps the keyboard.
    let open: (UUID, _ staying: Bool) -> Void
    let cancel: () -> Void

    func makeNSView(context: Context) -> SidebarKeyView { SidebarKeyView(area: self) }
    func updateNSView(_ view: SidebarKeyView, context: Context) { view.area = self }
}

final class SidebarKeyView: NSView {
    var area: SidebarKeyArea
    /// Letting the keyboard go was this list's own doing.
    fileprivate var released = false
    /// Until then, what a space opened with → shows (a chat's composer) does not keep the keyboard it takes.
    private var heldUntil = Date.distantPast

    init(area: SidebarKeyArea) {
        self.area = area
        super.init(frame: .zero)
        setAccessibilityElement(false)
        area.keyboard.view = self
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is unsupported") }

    override var acceptsFirstResponder: Bool { true }
    override var canBecomeKeyView: Bool { NSApp.isFullKeyboardAccessEnabled && super.canBecomeKeyView }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard window != nil else { return area.keyboard.cursor = nil }
        area.keyboard.view = self
        // The rows are drawn, and so known, by the next turn.
        if area.keyboard.requested { DispatchQueue.main.async { [weak self] in self?.takeKeyboard() } }
    }

    func takeKeyboard() {
        guard let window, area.keyboard.requested else { return }
        released = false
        if window.firstResponder === self { place() } else { window.makeFirstResponder(self) }
        area.keyboard.requested = false
    }

    override func becomeFirstResponder() -> Bool {
        released = false
        place()
        return true
    }

    override func resignFirstResponder() -> Bool {
        if !released, System.date() < heldUntil, NSApp.currentEvent?.type != .leftMouseDown {
            DispatchQueue.main.async { [weak self] in
                guard let self, let window else { return }
                window.makeFirstResponder(self)
            }
            return true
        }
        area.keyboard.cursor = nil
        return true
    }

    /// The ring on the row asked for, where it was, or the shown one.
    private func place() {
        let rows = area.rows()
        let wanted = [area.keyboard.start, area.keyboard.cursor, area.shown()].compactMap { $0 }
        area.keyboard.start = nil
        move(to: wanted.first(where: rows.contains) ?? rows.first)
    }

    private func move(to id: UUID?) {
        guard let id else { return }
        area.keyboard.cursor = id
        if NSWorkspace.shared.isVoiceOverEnabled, let window {
            NSAccessibility.post(element: window, notification: .announcementRequested,
                                 userInfo: [.announcement: area.label(id), .priority: NSAccessibilityPriorityLevel.high.rawValue])
        }
    }

    private func step(_ offset: Int) {
        let rows = area.rows()
        guard let cursor = area.keyboard.cursor, let index = rows.firstIndex(of: cursor) else { return place() }
        move(to: rows[min(max(index + offset, 0), rows.count - 1)])
    }

    override func keyDown(with event: NSEvent) {
        let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
        guard modifiers.isEmpty || modifiers == .option else { return super.keyDown(with: event) }
        let ends = modifiers == .option
        switch event.specialKey {
        case .upArrow: ends ? move(to: area.rows().first) : step(-1)
        case .downArrow: ends ? move(to: area.rows().last) : step(1)
        case .home: move(to: area.rows().first)
        case .end: move(to: area.rows().last)
        case .leftArrow: if let cursor = area.keyboard.cursor, let space = area.space(cursor) { move(to: space) }
        case .rightArrow:
            guard let cursor = area.keyboard.cursor, area.space(cursor) == nil else { return }
            heldUntil = System.date().addingTimeInterval(0.5)
            area.open(cursor, true)
        case .carriageReturn, .enter: openCursor()
        default:
            if event.charactersIgnoringModifiers == " " { openCursor() }
            else if event.keyCode == 53 { released = true; area.cancel() }
            else { super.keyDown(with: event) }
        }
    }

    private func openCursor() {
        guard let cursor = area.keyboard.cursor else { return }
        heldUntil = .distantPast
        released = true
        area.open(cursor, false)
    }
}

extension View {
    /// The keyboard's ring on a row (`SidebarKeyboard.cursor`).
    func sidebarCursor(_ on: Bool, cornerRadius: CGFloat) -> some View {
        overlay {
            if on {
                RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(Chrome.accent, lineWidth: 2)
                    .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
}
