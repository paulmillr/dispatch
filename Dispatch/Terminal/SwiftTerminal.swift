import DispatchCore
import AppKit
import Term
import TermApple

/// The Swift terminal (Vendor/Term): each terminal is a Session (its surface and Metal renderer) behind Dispatch's
/// TerminalView, configured by the same text Ghostty reads; helper panes draw through PaneBackend, restored history here.
@MainActor
final class SwiftEngine: TerminalEngine {
    private var config: Config
    private let backends = NSHashTable<AnyObject>.weakObjects()

    init(_ text: String, dark: Bool) throws {
        // Like ghostty_init: a Finder-launched app has no LANG; its terminals get the system's.
        Launch.ensureLocale()
        config = try Self.checked(text, dark: dark)
    }

    func configure(_ text: String, dark: Bool) throws {
        config = try Self.checked(text, dark: dark)
        for case let backend as any TerminalBackend in backends.allObjects { backend.configure(config) }
    }

    func register(_ backend: any TerminalBackend) { backends.add(backend) }

    func preview(view: TerminalView, renderer: NSView, scale: Double, history: [UInt8]) -> (any TerminalBackend)? {
        guard let backend = SwiftBackend(config: config, view: view, renderer: renderer, scale: scale, history: history) else { return nil }
        register(backend)
        return backend
    }

    /// Dispatch's config text as Ghostty reads it: its theme looked up in Ghostty's theme
    /// directories (GHOSTTY_RESOURCES_DIR, set by the runtime), the diagnostics kept.
    static func parse(_ text: String, dark: Bool) -> Config {
        var config = Config()
        config.load(Array(text.utf8))
        let environment = System.inherited
        config.finalize(dark: dark) {
            Config.theme($0, resources: environment["GHOSTTY_RESOURCES_DIR"].flatMap { $0.isEmpty ? nil : $0 }, environment: environment, diagnostics: &$1)
        }
        // A bundled scheme by its name (a custom one is a path, never glowing).
        if let theme = config.theme { config.glow = SchemeGroup.glowing.contains(dark ? theme.dark : theme.light) }
        return config
    }

    /// Like Ghostty's config: diagnostics fail it ("key: message", Ghostty's without its file:line).
    private static func checked(_ text: String, dark: Bool) throws -> Config {
        let config = parse(text, dark: dark)
        guard config.diagnostics.isEmpty else {
            throw TerminalRuntime.RuntimeError.message(config.diagnostics.map { $0.key.isEmpty ? $0.message : "\($0.key): \($0.message)" }.joined(separator: "\n"))
        }
        return config
    }
}

/// One read-only Session drawing restored history into the renderer view's layer.
@MainActor
final class SwiftBackend: TerminalBackend {
    let session: Session
    /// The view's copy, find, scrollbar and link events (the surface holds its host weakly).
    private let host: PreviewHost
    private let renderer: NSView
    /// The display the view was last on (setDisplayID).
    private var display: UInt32?
    /// Follows `MotionRate.terminalOutput` (its `changed`).
    private var paceObserver: NSObjectProtocol?

    /// A read-only preview terminal showing `history`; `view` (nil in tests) hears its surface's events.
    init?(config: Config, view: TerminalView? = nil, renderer: NSView, scale: Double, history: [UInt8]? = nil) {
        guard let session = try? Session(config: config, scale: scale, machine: System.machine.launch) else { return nil }
        (self.session, self.renderer, self.host) = (session, renderer, PreviewHost(view: view))
        // Layer-hosting, like Ghostty's renderer view.
        session.host(in: renderer)
        if let history { session.locked { history.withUnsafeBufferPointer { session.surface.feed($0) } } }
        // Attach the host after replaying saved history so replayed control sequences do not trigger side effects,
        // while interactive copy, search, scrollbar updates and link hover/open continue to work.
        session.locked { session.surface.host = host }
        // Output alone draws at the motion policy's terminal pace; input at the display's.
        session.outputFramesPerSecond = MotionRate.terminalOutput
        paceObserver = NotificationCenter.default.addObserver(forName: MotionRate.changed, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.session.outputFramesPerSecond = MotionRate.terminalOutput }
        }
    }

    isolated deinit {
        if let paceObserver { NotificationCenter.default.removeObserver(paceObserver) }
    }

    func configure(_ config: Config) { session.configure(config) }

    /// A surface call from the main queue, then the surface's queued work.
    private func call<T>(_ body: (Surface) -> T) -> T {
        defer { session.pump() }
        return session.locked { body(session.surface) }
    }

    var foregroundPID: UInt64 { 0 }
    var passwordInput: Bool { false }
    var needsConfirmQuit: Bool { false }
    var hasSelection: Bool { session.locked { session.surface.hasSelection } }
    var mouseCaptured: Bool { session.locked { session.surface.mouseCaptured } }
    var alternateScreen: Bool { session.locked { session.surface.alternateScreen } }
    var grid: TerminalGrid {
        session.locked {
            let s = session.surface.size, g = session.surface.terminal.grid
            return TerminalGrid(columns: g.cols, rows: g.rows, cellWidth: s.cell.width, cellHeight: s.cell.height, width: s.screen.width, height: s.screen.height)
        }
    }

    func close() { session.close() }
    func setFocus(_ focused: Bool) { session.setFocus(focused) }
    func setOcclusion(_ visible: Bool, presented: Bool) { session.setVisible(visible, release: presented ? .onMemoryPressure : .afterRetention) }
    func setContentScale(_ scale: Double) { session.setScale(scale) }
    func setSize(width: UInt32, height: UInt32) {
        // The hosted layer lives in TerminalView's coordinates: a tmux renderer
        // is anchored at the top, so its origin is not zero.
        session.layer.frame = renderer.frame
        session.setSize(width: Int(width), height: Int(height))
    }
    /// Frames are paced by the view's display link, which AppKit moves with the view, but a link
    /// whose display went away (a monitor disconnected, the displays slept) can stay silent: the
    /// session makes it again on another display, and after the displays woke.
    func setDisplayID(_ display: UInt32) {
        defer { self.display = display }
        if let previous = self.display, previous != display { session.relink() }
    }
    func relink() { session.relink() }
    func refresh() { session.refresh() }

    func key(_ key: TerminalKey) -> Bool {
        call { $0.key(key.action, keycode: key.keycode, mods: key.mods, consumed: key.consumed, composing: key.composing, unshifted: key.unshifted, text: Array((key.text ?? "").utf8)) }
    }
    func translationMods(_ mods: Mods) -> Mods { session.locked { session.surface.translationMods(mods) } }
    func preedit(_ text: String) { call { $0.setPreedit(Array(text.utf8)) } }
    func imePoint() -> (x: Double, y: Double, width: Double, height: Double) { session.locked { session.surface.imePoint() } }
    func text(_ text: String) { call { $0.text(Array(text.utf8)) } }
    func mouseButton(_ state: Surface.MouseButtonState, _ button: MouseEvent.Button, mods: Mods) -> Bool { call { $0.mouseButton(state, button, mods: mods) } }
    func mousePos(x: Double, y: Double, mods: Mods) { call { $0.mousePos(x: x, y: y, mods: mods) } }
    func mouseScroll(x: Double, y: Double, mods: Int32) { call { $0.scroll(x: x, y: y, mods: UInt8(truncatingIfNeeded: mods)) } }
    func bindingAction(_ action: String) -> Bool { call { $0.bindingAction(Array(action.utf8)) } }

    func readText(_ region: PointTag) -> String { session.locked { String(decoding: session.surface.readText(region), as: UTF8.self) } }
    func readHistory() -> String { session.locked { String(decoding: session.surface.readPrimaryText(), as: UTF8.self) } }
    func readSelection() -> String? { session.locked { session.surface.readSelection().map { String(decoding: $0, as: UTF8.self) } } }
    func cursorFaintTail() -> (column: UInt32, row: UInt32, faint: Bool) {
        let t = session.locked { session.surface.cursorFaintTail() }
        return (UInt32(t.x), UInt32(t.y), t.faint)
    }
    func cursorSuggestion() -> Int { session.locked { session.surface.cursorSuggestion() } }
}

/// The surface's host: Dispatch's policy (and TermTool's ToolHost that the differential tests
/// check against Ghostty): actions become
/// TerminalEvents, the clipboard follows TerminalClipboard. Called on the main queue.
enum TerminalLinkPolicy {
    static func confirmationScheme(for value: String) -> String? {
        if opensHyperlink(value) { return nil }
        if let scheme = URLComponents(string: value)?.scheme?.lowercased(), !scheme.isEmpty { return scheme }
        return "local"
    }

    /// Whether an OSC 8 hyperlink's target may open: a web address with a host. Its text can say anything, so it is
    /// never opened without asking (`openHyperlink`).
    static func opensHyperlink(_ value: String) -> Bool {
        guard !value.isEmpty, !value.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7F }) else { return false }
        guard let url = URLComponents(string: value), let scheme = url.scheme?.lowercased() else { return false }
        return ["http", "https"].contains(scheme) && !(url.host ?? "").isEmpty
    }

    /// ⌘-click on an OSC 8 hyperlink: asks with its target shown (a sheet on the terminal's window), then opens it in the
    /// default browser; any other target is refused with a beep.
    @MainActor static func openHyperlink(_ value: String, from view: TerminalView?) {
        guard opensHyperlink(value) else { NSSound.beep(); return }
        let alert = NSAlert()
        alert.messageText = "Open this link?"
        alert.informativeText = String(value.prefix(512))
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: "Open")
        guard AppDelegate.runSheet(alert, in: view?.window) == .alertSecondButtonReturn else { return }
        let opener = Process()
        opener.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        opener.arguments = [value]
        try? opener.run()
    }
}

/// Host callbacks for read-only restored/gone preview surfaces: copy, search, scrollbar and link hover/open.
private final class PreviewHost: SurfaceHost {
    weak var view: TerminalView?

    init(view: TerminalView?) { self.view = view }

    func perform(_ action: SurfaceAction) -> Bool {
        let text = { (bytes: [UInt8]) in String(decoding: bytes, as: UTF8.self) }
        let event: TerminalEvent
        switch action {
        case .startSearch(let needle): event = .startSearch(text(needle))
        case .endSearch: event = .endSearch
        case .searchTotal(let n): event = .searchTotal(n)
        case .searchSelected(let n): event = .searchSelected(n)
        case .scrollbar(let s): event = .scrollbar(TerminalScrollState(total: UInt64(s.total), offset: UInt64(s.offset), visible: UInt64(s.len)))
        case .mouseShape(let shape): event = .mouseShape(shape.name)
        case .mouseOverLink(let url): event = .linkHover(url.isEmpty ? nil : text(url))
        case .openURL(let kind, let url) where kind == .osc8:
            let target = text(url), view = view
            DispatchQueue.main.async { MainActor.assumeIsolated { TerminalLinkPolicy.openHyperlink(target, from: view) } }
            return true
        default: return false
        }
        view?.handle(event)
        return true
    }

    func setClipboard(_ location: SurfaceMessage.Clipboard, _ contents: [ClipboardContent], confirm: Bool) {
        guard !confirm, let content = contents.first(where: { $0.mime == Array("text/plain".utf8) }) else { return }
        TerminalClipboard.write(String(decoding: content.data, as: UTF8.self))
    }

    func clipboardRequest(_ location: SurfaceMessage.Clipboard, _ request: ClipboardRequest, mimes: [[UInt8]], list: Bool) -> ClipboardReadResult {
        .unsupported
    }

    func open(_ kind: SurfaceAction.OpenKind, _ url: [UInt8]) throws { throw CocoaError(.featureUnsupported) }

    func exists(_ path: [UInt8]) -> Bool { false }
}
