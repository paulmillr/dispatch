import AppKit
import SwiftUI

/// A file's code over Commits' history (`GitCommitsView`), in a window of its own as large as the pane, which moves and resizes
/// with it. Inside the main window, whatever it was drawn in, a click on it went to the row under it once the pointer had
/// rested there: SwiftUI gives a pointer that hovers to one view and ignores what is drawn over that.
struct GitCodeWindow<Content: View>: NSViewRepresentable {
    let content: Content
    /// esc and ↑ ↓ while the code has the keyboard (a selection in it); else the history has them.
    let close: () -> Void
    let step: (Int) -> Void

    func makeNSView(context: Context) -> GitCodeAnchor { GitCodeAnchor() }

    func updateNSView(_ view: GitCodeAnchor, context: Context) {
        view.close = close
        view.step = step
        view.content = AnyView(content)
    }

    static func dismantleNSView(_ view: GitCodeAnchor, coordinator: ()) { view.dismiss() }
}

/// Where the code's window goes: this view's place in the main one.
final class GitCodeAnchor: NSView {
    var close: () -> Void = {}
    var step: (Int) -> Void = { _ in }
    var content = AnyView(EmptyView()) { didSet { hosting?.rootView = content } }
    private var panel: GitCodePanel?
    private var hosting: NSHostingView<AnyView>?
    private var observers: [NSObjectProtocol] = []

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        dismiss()
        guard window != nil else { return }
        // Its superviews' frames too: a divider moves the pane without laying this view out.
        var view: NSView? = self
        while let next = view {
            next.postsFrameChangedNotifications = true
            observers.append(NotificationCenter.default.addObserver(forName: NSView.frameDidChangeNotification, object: next, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.place() }
            })
            view = next.superview
        }
        place()
    }

    override func layout() { super.layout(); place() }
    override func viewDidHide() { super.viewDidHide(); panel?.orderOut(nil) }
    override func viewDidUnhide() { super.viewDidUnhide(); place() }

    private func place() {
        guard let window, !isHiddenOrHasHiddenAncestor, bounds.width > 1, bounds.height > 1 else { return }
        let frame = window.convertToScreen(convert(bounds, to: nil))
        if let panel {
            if panel.frame != frame { panel.setFrame(frame, display: true) }
            if panel.parent == nil { window.addChildWindow(panel, ordered: .above) }
            return
        }
        let panel = GitCodePanel(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.backgroundColor = .clear
        panel.isOpaque = false
        panel.hasShadow = false
        // The history keeps the keyboard until something in the code needs it.
        panel.becomesKeyOnlyIfNeeded = true
        panel.anchor = self
        let hosting = NSHostingView(rootView: content)
        hosting.sizingOptions = []
        panel.contentView = hosting
        self.panel = panel
        self.hosting = hosting
        window.addChildWindow(panel, ordered: .above)
    }

    func dismiss() {
        for observer in observers { NotificationCenter.default.removeObserver(observer) }
        observers = []
        guard let panel else { return }
        let key = panel.isKeyWindow, parent = panel.parent
        parent?.removeChildWindow(panel)
        panel.orderOut(nil)
        panel.contentView = nil
        self.panel = nil
        hosting = nil
        if key { parent?.makeKey() }
    }
}

final class GitCodePanel: NSPanel {
    weak var anchor: GitCodeAnchor?
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    override func cancelOperation(_ sender: Any?) { anchor?.close() }

    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 53: anchor?.close()
        case 125: anchor?.step(1)
        case 126: anchor?.step(-1)
        default: super.keyDown(with: event)
        }
    }
}
