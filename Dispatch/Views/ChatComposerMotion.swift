import SwiftUI

/// Animate only the composer's chrome; the native editor and transcript retain
/// their geometry, selection, and scroll position during a split focus change.
struct ChatComposerFocusChrome: View {
    let session: ChatSession
    let focused: Bool
    /// Open though unfocused: the pane keeps a draft (ChatView.composerShown); the surface stays, its focus edge goes.
    var shown: Bool? = nil
    let lineHeight: CGFloat
    /// Glass only: where the unfocused reply button sits, from the composer's bottom-trailing corner.
    var buttonInset = CGSize.zero
    @MotionReduced private var reduceMotion

    var body: some View {
        let open = shown ?? focused
        GeometryReader { geometry in
            if LiquidGlassStore.shared.active {
                // The composer's frame is the glass. Unfocused it is the round reply button (ChatView draws its
                // icon) where Send sits on the footer row; focus grows it from that corner into the composer, the
                // circle easing into the composer's corners, with the borders (working animation included) on its edge.
                // Unfocused while the agent works, the row shows its activity on the pane's own background.
                let working = AgentWorkingState.isWorking(session)
                let radius: CGFloat = open ? 12 : lineHeight / 2
                Color.clear
                    .liquidGlass(in: RoundedRectangle(cornerRadius: radius, style: .continuous))
                    .opacity(open || !working ? 1 : 0)
                    .overlay {
                        Color.clear.modifier(ChatComposerBorder(session: session, active: focused, cornerRadius: radius))
                            .opacity(open ? 1 : 0)
                    }
                    .frame(width: open ? geometry.size.width : lineHeight, height: open ? geometry.size.height : lineHeight)
                    .padding(.trailing, open ? 0 : buttonInset.width).padding(.bottom, open ? 0 : buttonInset.height)
                    .frame(width: geometry.size.width, height: geometry.size.height, alignment: .bottomTrailing)
                    .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.24), value: open)
            } else {
                Color.clear
                    .chatPanel(Chrome.sidebar, bordered: false)
                    .modifier(ChatComposerBorder(session: session, active: focused))
                    .frame(height: open ? geometry.size.height : lineHeight)
                    .opacity(open ? 1 : 0)
                    .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.18), value: open)
            }
        }.allowsHitTesting(false).accessibilityHidden(true)
    }
}

struct ChatComposerBorder: ViewModifier {
    @Environment(\.chatTheme) private var theme
    @MotionReduced private var reduceMotion
    let session: ChatSession
    var active = true
    /// Follows the surface it borders: the flat panel's 8 points, or the glass composer's rounder corners.
    var cornerRadius: CGFloat = 8
    @State private var visible = false

    func body(content: Content) -> some View {
        // A reply bubble that carries the activity (ChatReplyHalo) leaves the composer neutral; once its light settled
        // the composer's comes back, fading in (and only then: a turn's own start and end change it at once).
        let handedOff = session.replyHaloOwnsActivity
        let working = AgentWorkingState.isWorking(session) && !handedOff
        let handOff: Animation? = reduceMotion ? nil : .easeInOut(duration: 0.4)
        content
            .overlay {
                RoundedRectangle(cornerRadius: cornerRadius)
                    .stroke(theme.accent.opacity(working ? 0.06 : theme.radioLog && active ? 0.07 : 0), lineWidth: 6)
                    .allowsHitTesting(false).accessibilityHidden(true)
                    .animation(handOff, value: handedOff)
            }
            .overlay {
                RoundedRectangle(cornerRadius: cornerRadius)
                    .strokeBorder(working ? theme.accent.opacity(0.35)
                                  // On glass the panel's own edge already frames the idle input.
                                  : (session.drafts.shape.multiline ? theme.muted.opacity(0.55)
                                     : theme.radioLog && active ? theme.accent.opacity(0.5)
                                     : LiquidGlassStore.shared.active ? .clear : theme.border))
                    .allowsHitTesting(false).accessibilityHidden(true)
                    .animation(handOff, value: handedOff)
            }
            .overlay {
                ZStack {
                    if working && !AgentWorkingState.isWaiting(session) && !reduceMotion && session.showChat {
                        ChatComposerAnimatedBorder(accent: theme.accent, moving: visible && active, radius: cornerRadius - 0.5)
                            .transition(.opacity)
                    }
                }
                .allowsHitTesting(false).accessibilityHidden(true)
                .animation(handOff, value: handedOff)
            }
            .onAppear { visible = true }
            .onDisappear { visible = false }
    }
}

/// Animate in the compositor. A display-link callback that updates a SwiftUI
/// Canvas still depends on SwiftUI scheduling and main-thread rendering per frame.
struct ChatComposerAnimatedBorder: NSViewRepresentable {
    let accent: Color
    let moving: Bool
    var radius: CGFloat = 7.5

    func makeNSView(context: Context) -> BorderView { BorderView(accent: accent) }

    func updateNSView(_ view: BorderView, context: Context) {
        view.accent = accent
        view.moving = moving
        view.radius = radius
    }

    static func dismantleNSView(_ view: BorderView, coordinator: ()) { view.stop() }

    /// Shared nested-dash perimeter light used by both the composer's working border and the transcript reply halo.
    @MainActor
    enum LapBands {
        static let count = 24
        static let duration: CFTimeInterval = 4

        static func make(in parent: CALayer?) -> [CAShapeLayer] {
            (0..<count).map { _ in
                let band = CAShapeLayer()
                band.fillColor = nil; band.lineWidth = 1; band.lineCap = .butt
                parent?.addSublayer(band)
                return band
            }
        }

        static func layout(_ bands: [CAShapeLayer], bounds: CGRect, path: CGPath, perimeter: CGFloat) {
            for (index, band) in bands.enumerated() {
                let length = perimeter * 0.22 * (1 - CGFloat(index) / CGFloat(bands.count))
                band.frame = bounds; band.path = path
                band.lineDashPattern = [NSNumber(value: length), NSNumber(value: perimeter - length)]
                band.lineDashPhase = length / 2
            }
        }

        static func applyColors(_ bands: [CAShapeLayer], accent: Color) {
            var previous: CGFloat = 0
            // Nested dashes form the same soft, symmetric highlight without
            // adjacent segment seams. Each inner band adds only the missing alpha.
            for (index, band) in bands.enumerated() {
                let alpha = 0.8 * pow(sin(.pi * (CGFloat(index) + 0.5) / CGFloat(2 * bands.count)), 2)
                band.strokeColor = NSColor(accent).withAlphaComponent((alpha - previous) / (1 - previous)).cgColor
                previous = alpha
            }
        }

        static func start(_ bands: [CAShapeLayer], perimeter: CGFloat, window: NSWindow, key: String) {
            let rate = MotionRate.range(for: window)
            let now = CACurrentMediaTime()
            let start = now - now.truncatingRemainder(dividingBy: duration)
            for band in bands {
                let animation = CABasicAnimation(keyPath: "lineDashPhase")
                animation.fromValue = band.lineDashPhase
                animation.toValue = band.lineDashPhase - perimeter
                animation.duration = duration; animation.repeatCount = .infinity
                animation.timingFunction = CAMediaTimingFunction(name: .linear)
                animation.beginTime = band.convertTime(start, from: nil)
                animation.preferredFrameRateRange = rate
                band.add(animation, forKey: key)
            }
        }

        static func stop(_ bands: [CAShapeLayer], key: String) {
            for band in bands { band.removeAnimation(forKey: key) }
        }
    }

    final class BorderView: NSView {
        var accent: Color { didSet { if accent != oldValue { updateColors() } } }
        var moving = false { didSet { if moving != oldValue { updateAnimations() } } }
        var radius: CGFloat = 7.5 { didSet { if radius != oldValue { pathSize = .zero; needsLayout = true } } }
        private(set) var bands: [CAShapeLayer] = []
        private var perimeter: CGFloat = 0
        private var pathSize: CGSize = .zero
        static let animationKey = "composer-border-lap"

        init(accent: Color) {
            self.accent = accent
            super.init(frame: .zero)
            wantsLayer = true
            bands = LapBands.make(in: layer)
            updateColors()
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError() }
        override var isFlipped: Bool { true }
        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func layout() {
            super.layout()
            guard pathSize != bounds.size else { return }
            pathSize = bounds.size
            let rect = bounds.insetBy(dx: 0.5, dy: 0.5)
            guard rect.width > 0, rect.height > 0 else { perimeter = 0; stop(); return }
            let radius = min(self.radius, min(rect.width, rect.height) / 2)
            let path = CGMutablePath()
            // The flipped view's increasing angles trace clockwise from top center.
            path.move(to: CGPoint(x: rect.midX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - radius, y: rect.minY))
            path.addArc(center: CGPoint(x: rect.maxX - radius, y: rect.minY + radius), radius: radius,
                        startAngle: -.pi / 2, endAngle: 0, clockwise: false)
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - radius))
            path.addArc(center: CGPoint(x: rect.maxX - radius, y: rect.maxY - radius), radius: radius,
                        startAngle: 0, endAngle: .pi / 2, clockwise: false)
            path.addLine(to: CGPoint(x: rect.minX + radius, y: rect.maxY))
            path.addArc(center: CGPoint(x: rect.minX + radius, y: rect.maxY - radius), radius: radius,
                        startAngle: .pi / 2, endAngle: .pi, clockwise: false)
            path.addLine(to: CGPoint(x: rect.minX, y: rect.minY + radius))
            path.addArc(center: CGPoint(x: rect.minX + radius, y: rect.minY + radius), radius: radius,
                        startAngle: .pi, endAngle: 3 * .pi / 2, clockwise: false)
            path.closeSubpath()
            perimeter = 2 * (rect.width + rect.height) + (2 * .pi - 8) * radius
            CATransaction.begin(); CATransaction.setDisableActions(true)
            LapBands.layout(bands, bounds: bounds, path: path, perimeter: perimeter)
            CATransaction.commit()
            updateAnimations()
        }

        private func updateColors() {
            CATransaction.begin(); CATransaction.setDisableActions(true)
            LapBands.applyColors(bands, accent: accent)
            CATransaction.commit()
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            NotificationCenter.default.removeObserver(self)
            if let window {
                for name in [NSWindow.didChangeScreenNotification, NSWindow.didChangeOcclusionStateNotification] {
                    NotificationCenter.default.addObserver(self, selector: #selector(updateAnimations), name: name, object: window)
                }
                NotificationCenter.default.addObserver(self, selector: #selector(updateAnimations), name: MotionRate.changed, object: nil)
            }
            updateScale()
            updateAnimations()
        }

        override func viewDidChangeBackingProperties() {
            super.viewDidChangeBackingProperties()
            updateScale()
        }

        private func updateScale() {
            let scale = window?.backingScaleFactor ?? 2
            for band in bands { band.contentsScale = scale }
        }

        @objc private func updateAnimations() {
            stop()
            // Low Power Mode: no light, the steady accent edge under it (ChatComposerBorder) says the agent works.
            let still = !MotionRate.decorates
            if layer?.isHidden != still { layer?.isHidden = still }
            guard moving, !still, let window, window.occlusionState.contains(.visible), perimeter > 0 else { return }
            #if DISPATCH_BENCHMARK
            guard !HostScalingAnimationProbe.paused else { return }
            #endif
            LapBands.start(bands, perimeter: perimeter, window: window, key: Self.animationKey)
        }

        func stop() { LapBands.stop(bands, key: Self.animationKey) }
    }
}

/// The ◆ pulses while a dot circles it; still, the ◆ rests at full strength.
struct ChatComposerOrbit: NSViewRepresentable {
    let moving: Bool
    /// The Thinking row's ◆ is its text's size and its dot smaller, in a wider slot.
    var glyph: Font = .system(size: 11.5)
    var dot: CGFloat = 4
    var width: CGFloat = 16

    func makeNSView(context: Context) -> OrbitView { OrbitView(accent: context.environment.chatTheme.accent) }

    func updateNSView(_ view: OrbitView, context: Context) {
        view.style = .init(accent: context.environment.chatTheme.accent, glyph: glyph, dot: dot)
        view.moving = moving
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: OrbitView, context: Context) -> CGSize? {
        CGSize(width: width, height: 20)
    }

    static func dismantleNSView(_ view: OrbitView, coordinator: ()) { view.stop() }

    final class OrbitView: CompositorView {
        struct Style: Equatable {
            var accent: Color, glyph: Font = .system(size: 11.5), dot: CGFloat = 4
        }
        var style: Style { didSet { if style != oldValue { redraw() } } }
        let diamond = CALayer(), orbit = CALayer()
        private let dot = CALayer()

        init(accent: Color) {
            style = Style(accent: accent)
            super.init()
            orbit.addSublayer(dot)
            orbit.isHidden = true
            layer?.addSublayer(diamond); layer?.addSublayer(orbit)
        }

        override func layout() {
            super.layout()
            CATransaction.begin(); CATransaction.setDisableActions(true)
            diamond.position = CGPoint(x: bounds.midX, y: bounds.midY)
            orbit.frame = bounds
            dot.position = CGPoint(x: bounds.midX, y: bounds.midY - 8)
            CATransaction.commit()
        }

        override func redraw() {
            draw(Text("◆").font(style.glyph).foregroundStyle(style.accent), into: diamond)
            draw(Circle().fill(style.accent).frame(width: style.dot, height: style.dot).shadow(color: style.accent.opacity(0.7), radius: 3)
                    .padding(6), into: dot)
        }

        /// One 1.6 s breath of `keyPath` from `low` to `high` and back, eased; the ◆ and the label it names breathe
        /// together. (1 - cos) / 2 sampled at 33 points: linear steps stay within 0.3% of the curve.
        static func breath(_ keyPath: String, from low: Double, to high: Double) -> CAKeyframeAnimation {
            let times = (0...32).map { Double($0) / 32 }
            let animation = CAKeyframeAnimation(keyPath: keyPath)
            animation.values = times.map { low + (high - low) * (1 - cos($0 * 2 * .pi)) / 2 }
            animation.keyTimes = times.map { NSNumber(value: $0) }
            animation.duration = 1.6
            return animation
        }

        override func start() {
            orbit.isHidden = false
            let breathe = CAAnimationGroup()
            breathe.animations = [Self.breath("opacity", from: 0.55, to: 1), Self.breath("transform.scale", from: 0.92, to: 1.08)]
            breathe.duration = 1.6
            loop(breathe, on: diamond, upTo: MotionRate.glow)
            let circle = CABasicAnimation(keyPath: "transform.rotation.z")
            circle.fromValue = 0; circle.toValue = 2 * Double.pi; circle.duration = 1.4
            loop(circle, on: orbit, upTo: MotionRate.orbit)
        }

        override func stop() {
            super.stop()
            orbit.isHidden = true
        }
    }
}

/// While moving, an ink copy of the label shows through a band sweeping across it.
struct ChatComposerStatus: View {
    @Environment(\.chatTheme) private var theme
    let label: String
    let moving: Bool

    var body: some View {
        Text(label).fontWeight(.medium).lineLimit(1).foregroundStyle(theme.muted)
            .overlay {
                if moving { ChatComposerShimmer(label: label).accessibilityHidden(true) }
            }
    }
}

struct ChatComposerShimmer: NSViewRepresentable {
    let label: String
    /// The label itself in this color, breathing with the ◆, for a label whose own text is hidden meanwhile (the
    /// Thinking row's); nil draws only the shimmer over it.
    var breathing: Color?

    func makeNSView(context: Context) -> ShimmerView { ShimmerView() }

    func updateNSView(_ view: ShimmerView, context: Context) {
        view.style = .init(label: label, font: context.environment.font, truncation: context.environment.truncationMode,
                           ink: context.environment.chatTheme.ink, breathing: breathing)
        view.moving = true
    }

    static func dismantleNSView(_ view: ShimmerView, coordinator: ()) { view.stop() }

    final class ShimmerView: CompositorView {
        struct Style: Equatable {
            var label = "", font: Font?, truncation = Text.TruncationMode.tail, ink = Color.clear, breathing: Color?
        }
        var style = Style() { didSet { if style != oldValue { redraw(); if style.breathing != oldValue.breathing { updateAnimations() } } } }
        let base = CALayer(), ink = CALayer(), band = CAGradientLayer()
        private var drawnSize: CGSize?
        private static let width: CGFloat = 35

        override init() {
            super.init()
            band.colors = [NSColor.clear, .black, .clear].map(\.cgColor)
            band.startPoint = CGPoint(x: 0, y: 0.5); band.endPoint = CGPoint(x: 1, y: 0.5)
            ink.mask = band
            // Still captures (CALayer.render(in:)) ignore masks: the copy shows only while its loop runs.
            ink.opacity = 0
            layer?.addSublayer(base); layer?.addSublayer(ink)
        }

        override func layout() {
            super.layout()
            guard drawnSize != bounds.size else { return }
            redraw()
            updateAnimations()
        }

        override func redraw() {
            guard bounds.width > 0 else { return }
            drawnSize = bounds.size
            let text = Text(style.label).font(style.font).fontWeight(.medium).lineLimit(1).truncationMode(style.truncation)
            draw(text.foregroundStyle(style.ink), into: ink, proposal: ProposedViewSize(bounds.size))
            if let color = style.breathing { draw(text.foregroundStyle(color), into: base, proposal: ProposedViewSize(bounds.size)) }
            CATransaction.begin(); CATransaction.setDisableActions(true)
            // Drawn at once, at full opacity until its loop runs: it stands in for the hidden label from the first frame.
            base.isHidden = style.breathing == nil
            base.position = CGPoint(x: base.bounds.midX, y: base.bounds.midY)
            ink.position = CGPoint(x: ink.bounds.midX, y: ink.bounds.midY)
            band.frame = CGRect(x: -Self.width, y: 0, width: Self.width, height: bounds.height)
            CATransaction.commit()
        }

        override func start() {
            guard bounds.width > 0 else { return }
            let show = CABasicAnimation(keyPath: "opacity")
            show.fromValue = 1; show.toValue = 1; show.duration = 2.4
            loop(show, on: ink, upTo: MotionRate.shimmer, decorative: true)
            let sweep = CABasicAnimation(keyPath: "position.x")
            sweep.fromValue = -Self.width / 2; sweep.toValue = bounds.width + Self.width / 2; sweep.duration = 2.4
            loop(sweep, on: band, upTo: MotionRate.shimmer, decorative: true)
            if style.breathing != nil { loop(ChatComposerOrbit.OrbitView.breath("opacity", from: 0.65, to: 1), on: base, upTo: MotionRate.glow) }
        }
    }
}

/// Continuous motion runs in the compositor. Chat views sit inside the window's nested
/// hosting views, where every SwiftUI update re-lays out the whole window: SwiftUI motion
/// costs that on each frame, and behind a slow layout the next frame lands in the same
/// window layout until AppKit stops its Update Constraints loop. A display-link callback
/// that updates SwiftUI has the same cost. SwiftUI only draws the still artwork.
class CompositorView: NSView {
    static let animationKey = "compositor-loop"
    var moving = false { didSet { if moving != oldValue { updateAnimations() } } }
    private var looping: [CALayer] = []

    init() {
        super.init(frame: .zero)
        wantsLayer = true
        setAccessibilityElement(false)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }
    override var isFlipped: Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        NotificationCenter.default.removeObserver(self)
        if let window {
            for name in [NSWindow.didChangeScreenNotification, NSWindow.didChangeOcclusionStateNotification] {
                NotificationCenter.default.addObserver(self, selector: #selector(updateAnimations), name: name, object: window)
            }
            NotificationCenter.default.addObserver(self, selector: #selector(updateAnimations), name: MotionRate.changed, object: nil)
        }
        redraw()
        updateAnimations()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        redraw()
    }

    @objc func updateAnimations() {
        stop()
        guard moving, let window, window.occlusionState.contains(.visible) else { return }
        #if DISPATCH_BENCHMARK
        guard !HostScalingAnimationProbe.paused else { return }
        #endif
        start()
    }

    /// Adds the loops; called whenever motion (re)starts, in a visible window.
    func start() {}
    /// Redraws still artwork for the current inputs and backing scale.
    func redraw() {}

    /// Repeats `animation` at MotionRate's rate, at most `cap` frames a second, phase-aligned to the media clock so
    /// every indicator with the same period moves together. A `decorative` loop stays off while MotionRate stills
    /// decoration (Low Power Mode): its layer keeps the still artwork.
    func loop(_ animation: CAAnimation, on layer: CALayer, upTo cap: Int = .max, decorative: Bool = false) {
        guard let window, !decorative || MotionRate.decorates else { return }
        let rate = MotionRate.range(for: window, upTo: cap)
        let now = CACurrentMediaTime()
        animation.repeatCount = .infinity
        animation.timingFunction = CAMediaTimingFunction(name: .linear)
        animation.beginTime = layer.convertTime(now - now.truncatingRemainder(dividingBy: animation.duration), from: nil)
        animation.preferredFrameRateRange = rate
        layer.add(animation, forKey: Self.animationKey)
        looping.append(layer)
    }

    func stop() {
        for layer in looping { layer.removeAnimation(forKey: Self.animationKey) }
        looping.removeAll()
    }

    /// SwiftUI renders still content once; its layer moves in the compositor.
    func draw(_ content: some View, into layer: CALayer, proposal: ProposedViewSize = .unspecified) {
        let renderer = ImageRenderer(content: content)
        renderer.proposedSize = proposal
        let scale = window?.backingScaleFactor ?? 2
        renderer.scale = scale
        let image = renderer.cgImage
        CATransaction.begin(); CATransaction.setDisableActions(true)
        layer.contents = image
        layer.contentsScale = scale
        layer.bounds.size = CGSize(width: CGFloat(image?.width ?? 0) / scale, height: CGFloat(image?.height ?? 0) / scale)
        CATransaction.commit()
    }
}
