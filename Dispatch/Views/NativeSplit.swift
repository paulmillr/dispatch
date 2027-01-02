import AppKit
import SwiftUI

/// Explicit initial geometry avoids SwiftUI split views giving a new sibling
/// the leftover width of the previously full-size terminal host.
struct NativeSplit: NSViewRepresentable {
    @Environment(\.appTypography) private var typography
    private var styledFirst: AnyView { AnyView(first.environment(\.appTypography, typography)) }
    private var styledSecond: AnyView { AnyView(second.environment(\.appTypography, typography)) }
    @MotionReduced private var reduceMotion
    let first: AnyView
    let second: AnyView
    let axis: SplitAxis
    var sidebar = false
    /// The sidebar's divider: the palette's, or the scheme's hairline while the sidebar matches the terminal.
    var sidebarDivider = Chrome.palette.sidebarDivider
    var firstHidden = false
    /// The sidebar column's width while shown; a divider drag writes it back.
    var sidebarWidth: Binding<CGFloat>?
    /// The sidebar's rail (SpaceSidebar's rail): its width, and whether it shows in place of the column. A drag under
    /// half the column's minimum snaps to it and writes `rail` back; one out past that point snaps to the column.
    var railWidth: CGFloat?
    var rail: Binding<Bool>?
    /// Told as the view gets too narrow for the column beside the content, and as it has room for it again: the caller
    /// then draws the rail (`rail`) whatever was chosen.
    var squeezed: ((Bool) -> Void)?
    /// How far down the sidebar's divider starts: beside the rail the title row runs across it.
    var dividerTopInset: CGFloat = 0
    var initialFraction: CGFloat = 0.5
    var controlledFraction: CGFloat?
    var onDividerChange: ((CGFloat) -> Void)?
    var firstMinimumSize = PaneLayout.minimumPaneSize
    var secondMinimumSize = PaneLayout.minimumPaneSize
    var fractionChanged: ((Double) -> Void)?

    func makeNSView(context: Context) -> TerminalSplitView {
        let split = TerminalSplitView()
        split.isVertical = axis == .columns
        split.sidebar = sidebar
        if sidebar { split.dividerTint = NSColor(sidebarDivider) }
        split.initialFraction = initialFraction
        split.onDividerChange = onDividerChange
        split.applyControlledFraction(controlledFraction)
        split.firstMinimumSize = firstMinimumSize
        split.secondMinimumSize = secondMinimumSize
        split.dividerStyle = .thin
        split.delegate = split
        split.fractionChanged = fractionChanged
        let first = NSHostingView(rootView: styledFirst)
        let second = NSHostingView(rootView: styledSecond)
        first.sizingOptions = []
        second.sizingOptions = []
        // Titlebar tabs place the first pane under the traffic lights; the window already lays out around them.
        first.safeAreaRegions = []
        second.safeAreaRegions = []
        split.addArrangedSubview(sidebar ? SidebarClipView(host: first) : first)
        split.addArrangedSubview(second)
        split.onSidebarResize = sidebarWidth.map { width in { width.wrappedValue = $0 } }
        split.railWidth = railWidth
        split.onSqueeze = squeezed
        split.onRailChange = rail.map { rail in { rail.wrappedValue = $0 } }
        split.dividerTopInset = dividerTopInset
        split.applyRail(rail?.wrappedValue ?? false)
        if let sidebarWidth { split.applySidebarWidth(sidebarWidth.wrappedValue) }
        split.setSidebarHidden(firstHidden)
        return split
    }

    func updateNSView(_ split: TerminalSplitView, context: Context) {
        if sidebar { split.dividerTint = NSColor(sidebarDivider) }
        split.fractionChanged = fractionChanged
        split.onDividerChange = onDividerChange
        split.onSidebarResize = sidebarWidth.map { width in { width.wrappedValue = $0 } }
        split.onRailChange = rail.map { rail in { rail.wrappedValue = $0 } }
        split.onSqueeze = squeezed
        split.dividerTopInset = dividerTopInset
        if split.railWidth != railWidth {
            split.railWidth = railWidth
            split.resizeSubviews(withOldSize: split.bounds.size)
        }
        split.applyRail(rail?.wrappedValue ?? false)
        if let sidebarWidth { split.applySidebarWidth(sidebarWidth.wrappedValue) }
        if let clip = split.arrangedSubviews[0] as? SidebarClipView { clip.host.rootView = styledFirst }
        else { (split.arrangedSubviews[0] as? NSHostingView<AnyView>)?.rootView = styledFirst }
        (split.arrangedSubviews[1] as? NSHostingView<AnyView>)?.rootView = styledSecond
        if split.firstMinimumSize != firstMinimumSize || split.secondMinimumSize != secondMinimumSize {
            split.firstMinimumSize = firstMinimumSize
            split.secondMinimumSize = secondMinimumSize
            split.resizeSubviews(withOldSize: split.bounds.size)
        }
        split.setSidebarHidden(firstHidden, animated: !reduceMotion)
        split.applyControlledFraction(controlledFraction)
    }
}

final class TerminalSplitView: NSSplitView, NSSplitViewDelegate {
    // The window and split delegate supply the viewport and pane minima.
    // The default "no intrinsic metric" makes SwiftUI repeatedly fit the
    // entire hosted subtree with Auto Layout while its chat content scrolls.
    override var intrinsicContentSize: NSSize { .zero }
    var sidebar = false
    var initialFraction: CGFloat = 0.5
    var onDividerChange: ((CGFloat) -> Void)?
    /// A divider drag's new sidebar width.
    var onSidebarResize: ((CGFloat) -> Void)?
    private var controlledFraction: CGFloat?
    private var draggingDivider = false
    /// A fraction the server gave during a drag: a cancelled drag goes to it, not back to where the drag began.
    private var givenWhileDragging: CGFloat?
    var firstMinimumSize = PaneLayout.minimumPaneSize
    var secondMinimumSize = PaneLayout.minimumPaneSize
    var fractionChanged: ((Double) -> Void)?
    private var positioned = false
    /// A pane divider's share of the length as placed from outside a resize (a drag, the layout, a test): each resize
    /// places it from this share, so where it ends never depends on the resizes in between (each would round it anew).
    private var share: CGFloat?
    private var resizing = false
    private(set) var sidebarHidden = false
    private var sidebarWidth: CGFloat = 264
    /// The rail's width; nil: this sidebar has none.
    var railWidth: CGFloat?
    /// The sidebar shows as its rail (`railWidth` wide), its column's width kept in `sidebarWidth`.
    private(set) var rail = false
    /// A divider drag snapped to or from the rail.
    var onRailChange: ((Bool) -> Void)?
    /// Too narrow for the sidebar's column at its minimum and the content beside it at its own (`sidebarContent`).
    private(set) var squeezed = false
    var onSqueeze: ((Bool) -> Void)?
    /// What the content keeps beside the sidebar's column.
    static let sidebarContent: CGFloat = 420
    private var columnMinimum: CGFloat { max(200, firstMinimumSize.width) }

    /// The rail is drawn by the caller, so it shows once its content does: neither is laid out at the other's width.
    private func measureSqueeze() {
        guard sidebar, railWidth != nil, bounds.width > 0 else { return }
        let on = bounds.width - super.dividerThickness < columnMinimum + max(Self.sidebarContent, secondMinimumSize.width)
        guard on != squeezed else { return }
        squeezed = on
        if let onSqueeze { DispatchQueue.main.async { onSqueeze(on) } }
    }
    /// How far down the divider starts (flipped: from the top).
    var dividerTopInset: CGFloat = 0 {
        didSet { if dividerTopInset != oldValue { needsDisplay = true } }
    }
    private var sidebarAnimation: SidebarSlide?
    private var animatedWidth: CGFloat?
    /// The narrower of the sidebar's widths before and after the slide: the content keeps the width beside it for
    /// the whole slide and only moves, so its terminals and chats lay out once rather than on every frame.
    private var slideNarrowest: CGFloat = 0
    var sidebarAnimating: Bool { animatedWidth != nil }
    override var dividerThickness: CGFloat { sidebarHidden ? 0 : super.dividerThickness }
    var dividerTint = NSColor(white: 0.13, alpha: 1) {
        didSet { if dividerTint != oldValue { needsDisplay = true } }
    }
    override var dividerColor: NSColor { dividerTint }

    func splitViewDidResizeSubviews(_ notification: Notification) {
        if sidebar, draggingDivider {
            userDidResize()
            if !sidebarHidden, !sidebarAnimating, arrangedSubviews.count == 2 {
                let width = arrangedSubviews[0].frame.width
                // The drag's constraint puts the divider either at the rail or within the column's range.
                let snapped = railWidth.map { abs(width - $0) < 0.5 } ?? false
                if snapped != rail {
                    rail = snapped
                    if let onRailChange { DispatchQueue.main.async { onRailChange(snapped) } }
                }
                if !snapped, let onSidebarResize {
                    sidebarWidth = width
                    DispatchQueue.main.async { onSidebarResize(width) }
                }
            }
        }
    }

    /// Takes the rail chosen elsewhere (a relaunch, the column opened for search). It snaps, as a drag does: the rail
    /// and the column are different layouts, and neither reads laid out at the other's width mid-slide.
    func applyRail(_ on: Bool) {
        guard sidebar, !draggingDivider, railWidth != nil, on != rail else { return }
        rail = on
        guard positioned, !sidebarHidden, !sidebarAnimating, arrangedSubviews.count == 2 else { return }
        resizeSubviews(withOldSize: bounds.size)
    }

    /// Only a placement from outside a resize (a drag, a test) moves a pane divider's share: AppKit's own layout passes
    /// (each frame of a sidebar slide) would round it anew each time, so where it ends would depend on the frames.
    override func setPosition(_ position: CGFloat, ofDividerAt index: Int) {
        super.setPosition(position, ofDividerAt: index)
        guard !sidebar, !resizing, positioned, arrangedSubviews.count == 2 else { return }
        let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
        guard length > 0 else { return }
        let fraction = (isVertical ? arrangedSubviews[0].frame.width : arrangedSubviews[0].frame.height) / length
        share = fraction
        if let fractionChanged { DispatchQueue.main.async { fractionChanged(fraction) } }
    }

    /// Takes the sidebar width chosen elsewhere (the floating panel's); a shown column moves to it at once.
    func applySidebarWidth(_ width: CGFloat) {
        guard sidebar, !draggingDivider, width != sidebarWidth else { return }
        sidebarWidth = width
        guard positioned, !sidebarHidden, !rail, !sidebarAnimating, arrangedSubviews.count == 2 else { return }
        setPosition(clamped(width, length: bounds.width - dividerThickness), ofDividerAt: 0)
    }

    func applyControlledFraction(_ fraction: CGFloat?) {
        guard let fraction else { return }
        if draggingDivider { givenWhileDragging = fraction; return }
        guard fraction != controlledFraction else { return }
        controlledFraction = fraction
        initialFraction = fraction
        share = fraction
        let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
        guard length > 0, arrangedSubviews.count == 2 else { return }
        resizing = true; defer { resizing = false }
        setPosition(clamped(length * fraction, length: length), ofDividerAt: 0)
    }

    override func mouseDown(with event: NSEvent) {
        if !sidebar, arrangedSubviews.count == 2, let window {
            let first = arrangedSubviews[0].frame, second = arrangedSubviews[1].frame
            let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
            let direction: CGFloat = isVertical || first.minY < second.minY ? 1 : -1
            let start = isVertical ? first.width : first.height
            let boundary = isVertical ? first.maxX : (direction > 0 ? first.maxY : first.minY)
            let point = convert(event.locationInWindow, from: nil)
            let origin = isVertical ? point.x : point.y
            if length > 0, (origin - boundary) * direction >= 0,
                (origin - boundary) * direction <= dividerThickness {
                draggingDivider = true
                givenWhileDragging = nil
                defer { draggingDivider = false }
                if event.clickCount == 2 {
                    setPosition(clamped(length / 2, length: length), ofDividerAt: 0)
                    userDidResize()
                    return
                }
                for next in sequence(state: (), next: { _ in
                    window.nextEvent(matching: [.leftMouseDragged, .leftMouseUp, .keyDown])
                }) {
                    if next.type == .keyDown {
                        if next.keyCode == 53 {
                            setPosition(start, ofDividerAt: 0)
                            draggingDivider = false
                            applyControlledFraction(givenWhileDragging)
                            return
                        }
                        continue
                    }
                    let point = convert(next.locationInWindow, from: nil)
                    let position = start + direction * ((isVertical ? point.x : point.y) - origin)
                    setPosition(clamped(position, length: length), ofDividerAt: 0)
                    if next.type == .leftMouseUp { userDidResize(); return }
                }
                return
            }
        }
        draggingDivider = true
        super.mouseDown(with: event)
        draggingDivider = false
        userDidResize()
    }

    func userDidResize() {
        guard arrangedSubviews.count == 2 else { return }
        let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
        guard length > 0 else { return }
        let first = arrangedSubviews[0].frame.size
        onDividerChange?((isVertical ? first.width : first.height) / length)
    }

    func setSidebarHidden(_ hidden: Bool, animated: Bool = false) {
        guard sidebar, arrangedSubviews.count == 2 else { return }
        if hidden == sidebarHidden {
            if !animated, sidebarAnimating {
                sidebarAnimation?.invalidate(); sidebarAnimation = nil; animatedWidth = nil
                if !hidden { arrangedSubviews[0].setFrameSize(NSSize(width: columnWidth, height: bounds.height)) }
                arrangedSubviews[0].isHidden = hidden
                resizeSubviews(withOldSize: bounds.size)
            }
            return
        }
        let start = arrangedSubviews[0].frame.width
        if hidden, !rail, !sidebarAnimating, start > 0, start != sidebarWidth {
            // The column reopens at the width it closed with; the shared width learns it too, or its next update
            // would restore the older one.
            sidebarWidth = start
            if let onSidebarResize { DispatchQueue.main.async { onSidebarResize(start) } }
        }
        sidebarHidden = hidden
        slide(from: start, to: hidden ? 0 : columnPosition(length: bounds.width - super.dividerThickness), hidden: hidden,
              animated: animated)
    }

    /// The sidebar's width as shown: the rail's, or the column's.
    private var columnWidth: CGFloat { rail ? railWidth ?? sidebarWidth : sidebarWidth }

    /// Where the sidebar's divider goes in `length`: the rail's width as it is, the column's within its range.
    private func columnPosition(length: CGFloat) -> CGFloat {
        if rail, let railWidth { return min(railWidth, max(0, length)) }
        return clamped(sidebarWidth, length: length)
    }

    /// Moves the sidebar's edge from `start` to `target`, sliding on the display's refreshes when animated.
    private func slide(from start: CGFloat, to target: CGFloat, hidden: Bool, animated: Bool) {
        sidebarAnimation?.invalidate(); sidebarAnimation = nil
        // Divider layers have their own AppKit layout; resizing our two hosts
        // alone leaves the old divider composited over the expanded terminal.
        needsLayout = true
        guard animated, window != nil, bounds.width > 0 else {
            animatedWidth = nil
            arrangedSubviews[0].isHidden = hidden
            resizeSubviews(withOldSize: bounds.size)
            return
        }
        arrangedSubviews[0].isHidden = false
        animatedWidth = start
        slideNarrowest = min(start, target)
        resizeSubviews(withOldSize: bounds.size)
        // Frames step with the display's refresh, so each one lands on a screen update.
        sidebarAnimation = SidebarSlide(view: self) { [weak self] elapsed in
            guard let self else { return true }
            let fraction = min(1, elapsed / InterfaceMotion.sidebarDuration)
            self.animatedWidth = start + (target - start) * (1 - pow(1 - fraction, 3))
            self.resizeSubviews(withOldSize: self.bounds.size)
            guard fraction >= 1 else { return false }
            self.sidebarAnimation = nil
            self.animatedWidth = nil
            self.arrangedSubviews[0].isHidden = hidden
            self.needsDisplay = true
            self.resizeSubviews(withOldSize: self.bounds.size)
            return true
        }
    }

    override func resizeSubviews(withOldSize oldSize: NSSize) {
        guard arrangedSubviews.count == 2 else { super.resizeSubviews(withOldSize: oldSize); return }
        measureSqueeze()
        if let clip = arrangedSubviews[0] as? SidebarClipView {
            clip.pinnedWidth = sidebarHidden || sidebarAnimating ? columnPosition(length: bounds.width - super.dividerThickness) : nil
        }
        if let width = animatedWidth {
            let position = min(max(0, width), bounds.width)
            // Only the strip the divider crossed needs redrawing; the whole view is a window-sized layer.
            let crossed = max(arrangedSubviews[0].frame.width, position) + super.dividerThickness
            setNeedsDisplay(NSRect(x: 0, y: 0, width: crossed, height: bounds.height))
            arrangedSubviews[0].frame = NSRect(x: 0, y: 0, width: position, height: bounds.height)
            // The content's width holds for the slide, so moving it doesn't resize it; the window's trailing edge
            // clips the overhang.
            let inset = slideNarrowest > 0 ? slideNarrowest + dividerThickness : 0
            arrangedSubviews[1].frame = NSRect(x: position + dividerThickness, y: 0,
                width: max(0, bounds.width - inset), height: bounds.height)
            return
        }
        // Manual child-frame changes leave NSSplitView's cached divider on
        // screen unless its own backing store is invalidated as well.
        needsDisplay = true
        if sidebarHidden {
            arrangedSubviews[0].frame = .zero
            arrangedSubviews[1].frame = bounds
            return
        }
        let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
        guard length > 0 else { return }
        // The sidebar returns to its chosen width whenever the window has room for it again.
        resizing = true; defer { resizing = false }
        super.resizeSubviews(withOldSize: oldSize)
        setPosition(sidebar ? columnPosition(length: length) : clamped(length * (share ?? initialFraction), length: length),
                    ofDividerAt: 0)
        positioned = true
    }

    private func clamped(_ value: CGFloat, length: CGFloat) -> CGFloat {
        guard length > 0 else { return 0 }
        let minimum = sidebar ? columnMinimum : (isVertical ? firstMinimumSize.width : firstMinimumSize.height)
        // Beside the sidebar the content keeps 420 pt: a narrow window narrows the sidebar (to its 200) before the panes,
        // and a narrower one has the rail (`squeezed`).
        let secondMinimum = sidebar ? max(min(Self.sidebarContent, length - minimum), secondMinimumSize.width)
            : (isVertical ? secondMinimumSize.width : secondMinimumSize.height)
        // Layout can update before the window grows to its new minimum size.
        // Keep temporary frames valid until that resize reaches this subtree.
        guard length >= minimum + secondMinimum else { return length * minimum / (minimum + secondMinimum) }
        let maximum = sidebar ? min(max(340, minimum * 1.7), length - secondMinimum) : length - secondMinimum
        return min(maximum, max(minimum, value))
    }

    func splitView(_ splitView: NSSplitView, constrainSplitPosition proposedPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        let length = (isVertical ? bounds.width : bounds.height) - dividerThickness
        if sidebar, let railWidth, squeezed || proposedPosition < Self.railSnap(rail: railWidth, column: columnMinimum) {
            return min(railWidth, max(0, length))
        }
        return clamped(proposedPosition, length: length)
    }

    /// Where a drag snaps between the rail and the column: halfway between the rail's width and the column's minimum.
    static func railSnap(rail: CGFloat, column: CGFloat) -> CGFloat { (rail + column) / 2 }

    /// Beside the rail the window's title row runs across the sidebar: the divider starts under it.
    override func drawDivider(in rect: NSRect) {
        guard sidebar, dividerTopInset > 0 else { super.drawDivider(in: rect); return }
        var line = rect
        line.size.height = max(0, rect.height - dividerTopInset)
        if isFlipped { line.origin.y = rect.minY + dividerTopInset }
        dividerColor.setFill()
        line.fill()
    }

    func splitView(_ splitView: NSSplitView, shouldHideDividerAt dividerIndex: Int) -> Bool { sidebarHidden }
    func splitView(_ splitView: NSSplitView, canCollapseSubview subview: NSView) -> Bool { false }
}

/// Calls `step` with the time since the slide began on each of the view's display refreshes, until it returns true.
@MainActor private final class SidebarSlide: NSObject {
    private var link: CADisplayLink?
    private var fallback: Timer?
    private var began: CFTimeInterval?
    private let step: (CFTimeInterval) -> Bool

    init(view: NSView, step: @escaping (CFTimeInterval) -> Bool) {
        self.step = step
        super.init()
        let link = view.displayLink(target: self, selector: #selector(tick(_:)))
        link.add(to: .main, forMode: .common)
        self.link = link
        // A window off screen gets no refreshes; the slide still ends on time.
        fallback = Timer.scheduledTimer(withTimeInterval: InterfaceMotion.sidebarDuration + 0.1, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.finish() }
        }
    }

    private func finish() {
        guard link != nil else { return }
        _ = step(.infinity)
        invalidate()
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = link.timestamp
        let began = self.began ?? now
        self.began = began
        if step(now - began) { invalidate() }
    }

    func invalidate() { link?.invalidate(); link = nil; fallback?.invalidate(); fallback = nil }
}

/// Animate the visible viewport, keeping the sidebar's text layout at its full
/// width. Real divider drags still resize the content normally.
final class SidebarClipView: NSView {
    let host: NSHostingView<AnyView>
    var pinnedWidth: CGFloat?
    init(host: NSHostingView<AnyView>) {
        self.host = host
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = true
        addSubview(host)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        positionContent()
    }
    override func layout() { super.layout(); positionContent() }
    private func positionContent() {
        let width = pinnedWidth ?? bounds.width
        host.frame = NSRect(x: bounds.width - width, y: 0, width: width, height: bounds.height)
    }
}
