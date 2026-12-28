import SwiftUI
import UIKit

/// The agent's thoughts since its last message, as a stack of cards: the newest in front, the edges of those before it
/// behind. A new one takes its place in front. A tap opens the stack into the distance, each older thought a card further
/// back, and a vertical drag travels through them; a card further back comes forward when tapped.
struct ChatThoughtBubble: View {
    let thoughts: ChatThoughts
    /// The agent works on: the newest is what it thinks now.
    let live: Bool
    let open: Bool
    let toggle: () -> Void
    /// Shows the whole of a thought longer than its card.
    let read: (ChatItem) -> Void
    @Environment(\.chatColumnWidth) private var column
    @Environment(\.chatMeasure) private var measure
    @Environment(\.chatPalette) private var palette
    @Environment(\.dynamicTypeSize) private var typeSize
    @ReduceMotion private var reduceMotion
    /// The thought in front, counted from the oldest; between two while one is on its way.
    @State private var position: Double
    /// `position` as the drag began.
    @State private var grabbed: Double?

    init(thoughts: ChatThoughts, live: Bool, open: Bool, toggle: @escaping () -> Void, read: @escaping (ChatItem) -> Void) {
        self.thoughts = thoughts; self.live = live; self.open = open; self.toggle = toggle; self.read = read
        _position = State(initialValue: Double(thoughts.items.count - 1))
    }

    private var last: Int { thoughts.items.count - 1 }
    private var front: Int { min(last, max(0, Int(position.rounded()))) }
    private var width: CGFloat { ChatMeasure.bubble(user: false, column: column, measure: measure) }
    private var motion: Animation? { reduceMotion ? nil : .snappy(duration: 0.35) }

    var body: some View {
        stack
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .gesture(pan)
            // The newest in front stays the newest; a reader further back keeps their place.
            .onChange(of: last) { (old: Int, new: Int) in
                let following = !open || Int(position.rounded()) >= old
                if following || position > Double(new) { withAnimation(motion) { position = Double(new) } }
            }
            .onChange(of: open) { (_: Bool, open: Bool) in
                if !open { withAnimation(motion) { position = Double(last) } }
            }
            .sensoryFeedback(.selection, trigger: front) { _, _ in open }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label)
            .accessibilityValue(last > 0 ? "\(front + 1) of \(last + 1)" : "")
            .accessibilityHint(open ? "Closes the thoughts" : last > 0 ? "Opens the thoughts before" : "Shows all of it")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { tapped(front) }
            .accessibilityAdjustableAction { step($0) }
            .accessibilityIdentifier("chat-thoughts")
    }

    private var stack: some View {
        VStack(alignment: .leading, spacing: 6) {
            ChatThoughtCards(texts: thoughts.items.map { Self.text($0.text) }, position: position, spread: open ? 1 : 0,
                             width: width, line: Self.line(typeSize), palette: palette, tapped: tapped)
            if open {
                Button(action: close) { scale }
                    .buttonStyle(.plain)
                    .transition(.opacity)
            }
        }
    }

    private var pan: ChatThoughtPan {
        ChatThoughtPan(room: { down in open && (down ? front > 0 : front < last) },
                       began: { grabbed = position },
                       moved: { (distance: CGFloat) in travel(to: (grabbed ?? position) - Double(distance / Self.travel)) },
                       ended: { (velocity: CGFloat) in
                           grabbed = nil
                           let landing = position - Double(velocity * 0.12 / Self.travel)
                           withAnimation(motion) { travel(to: landing.rounded()) }
                       })
    }

    private func travel(to place: Double) { position = min(Double(last), max(0, place)) }

    /// VoiceOver's swipe up and down: the next thought, the one before.
    private func step(_ direction: AccessibilityAdjustmentDirection) {
        guard last > 0 else { return }
        if !open { toggle() }
        travel(to: Double(front + (direction == .increment ? 1 : -1)))
    }

    /// How far a finger moves one thought on.
    private static let travel: CGFloat = 56

    private func tapped(_ index: Int) {
        if !open { withAnimation(motion) { toggle() } }
        else if index != front { withAnimation(motion) { position = Double(index) } }
        else if Self.cut(Self.text(thoughts.items[index].text), width: width, typeSize: typeSize) { read(thoughts.items[index]) }
        else { close() }
    }

    private func close() { withAnimation(motion) { position = Double(last); toggle() } }

    /// A tick per thought, the one in front lit, then which it is and how long they took.
    private var scale: some View {
        HStack(spacing: 8) {
            if last > 0 {
                // Past what fits, one tick stands for several.
                let ticks = min(last + 1, 32), lit = last == 0 ? 0 : Int((Double(front) / Double(last) * Double(ticks - 1)).rounded())
                HStack(alignment: .bottom, spacing: ticks > 16 ? 2.5 : 5) {
                    ForEach(0..<ticks, id: \.self) { index in
                        Capsule().fill(index == lit ? palette.accent : palette.muted.opacity(0.45)).frame(width: 2.5, height: index == lit ? 10 : 6)
                    }
                }
                .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: lit)
            }
            Spacer(minLength: 0)
            Text(Self.caption(front, of: thoughts, live: live)).monospacedDigit()
            Image(systemName: "chevron.up").font(.caption2.weight(.semibold))
        }
        .font(.caption)
        .foregroundStyle(palette.muted)
        .lineLimit(1)
        .padding(.horizontal, 12)
        .frame(width: width)
        .frame(minHeight: 28)
        .contentShape(Rectangle())
    }

    private var label: String { (live && front == last ? "Thinking: " : "Thought: ") + Self.text(thoughts.items[front].text) }

    /// "5 of 7 · 1m 8s"; without the time while the agent works.
    static func caption(_ index: Int, of thoughts: ChatThoughts, live: Bool) -> String {
        [thoughts.items.count > 1 ? "\(index + 1) of \(thoughts.items.count)" : nil, live ? nil : ChatTranscript.summaryElapsed(thoughts.elapsed)]
            .compactMap { $0 }.joined(separator: " · ")
    }

    /// A thought as running text: its lines joined, without Markdown's code and bold marks.
    static func text(_ text: String) -> String {
        text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }.joined(separator: " ")
            .replacingOccurrences(of: "`", with: "").replacingOccurrences(of: "**", with: "")
    }

    private static func font(_ size: DynamicTypeSize) -> UIFont {
        .preferredFont(forTextStyle: .footnote, compatibleWith: UITraitCollection(preferredContentSizeCategory: .init(size)))
    }
    /// One more line's height as the cards' text lays it out (a little more than the font's own), measured once per size.
    static func line(_ size: DynamicTypeSize) -> CGFloat {
        if let known = lines[size] { return known }
        func height(_ text: String) -> CGFloat {
            UIHostingController(rootView: Text(text).font(.footnote).environment(\.dynamicTypeSize, size))
                .sizeThatFits(in: CGSize(width: 1000, height: 1000)).height
        }
        let line = max(font(size).lineHeight, height("A\nA") - height("A"))
        lines[size] = line
        return line
    }
    private static var lines: [DynamicTypeSize: CGFloat] = [:]

    /// Whether an opened card cuts `text` short.
    static func cut(_ text: String, width: CGFloat, typeSize: DynamicTypeSize) -> Bool {
        let font = font(typeSize)
        let height = (text as NSString).boundingRect(with: CGSize(width: width - 2 * ChatThoughtCards.margin.width, height: .greatestFiniteMagnitude),
                                                     options: .usesLineFragmentOrigin, attributes: [.font: font], context: nil).height
        return (height / font.lineHeight).rounded() > CGFloat(ChatThoughtCards.lines.open)
    }
}

/// The cards, drawn for every place between two thoughts and between closed (`spread` 0) and open (1): a frame of the
/// animation is a frame of the drag.
struct ChatThoughtCards: View, Animatable {
    let texts: [String]
    var position: Double
    var spread: Double
    let width: CGFloat
    let line: CGFloat
    let palette: ChatPalette
    let tapped: (Int) -> Void

    static let margin = CGSize(width: 14, height: 9)
    /// How many lines the card in front shows.
    static let lines = (closed: 3, open: 10)

    nonisolated var animatableData: AnimatablePair<Double, Double> {
        get { .init(position, spread) }
        set { position = newValue.first; spread = newValue.second }
    }

    var body: some View {
        let position = min(Double(texts.count - 1), max(0, position))
        // Those that show, the one leaving toward the reader among them.
        let oldest = max(0, Int((position - (spread > 0 ? 5 : 3)).rounded(.up))), newest = min(texts.count - 1, Int(position.rounded(.up)))
        ChatThoughtLayout(position: position, spread: spread, count: texts.count, oldest: oldest, width: width, line: line) {
            ForEach(oldest...max(oldest, newest), id: \.self) { index in card(index, depth: position - Double(index)) }
        }
        // The one leaving goes down past the front card's place.
        .clipShape(Rectangle().inset(by: -1))
    }

    private var shape: UnevenRoundedRectangle {
        UnevenRoundedRectangle(cornerRadii: .init(topLeading: 20, bottomLeading: 6, bottomTrailing: 20, topTrailing: 20), style: .continuous)
    }

    private func card(_ index: Int, depth: Double) -> some View {
        let behind = max(0, depth), ahead = max(0, -depth)
        let across = Self.mix(1 - 0.055 * behind, pow(0.93, behind), spread), tall = Self.mix(1, pow(0.93, behind), spread)
        // Closed, two edges show; open, four cards. The next one fades in as the front one leaves.
        let seen = Self.mix(3 - behind, 5 - behind, spread)
        return Text(texts[index])
            .font(.footnote)
            .foregroundStyle(palette.muted)
            .multilineTextAlignment(.leading)
            .opacity(Self.mix(1 - 1.6 * behind, 1 - 0.18 * behind, spread))
            .padding(.horizontal, Self.margin.width)
            .padding(.vertical, Self.margin.height)
            // A single thought hugs its text; a stack is as wide however they differ.
            .frame(maxWidth: texts.count > 1 ? .infinity : nil, maxHeight: .infinity, alignment: .topLeading)
            .background {
                shape.fill(palette.canvas)
                    .overlay { shape.strokeBorder(palette.muted.opacity(max(0.15, 0.5 - 0.07 * behind)), lineWidth: 1) }
            }
            .contentShape(Rectangle())
            .onTapGesture { tapped(index) }
            .scaleEffect(x: across, y: tall, anchor: .top)
            // Opaque until it is nearly out: two texts never show through each other.
            .opacity(min(1, max(0, seen)) * min(1, max(0, (1 - ahead) / 0.25)))
            .zIndex(-depth)
    }

    nonisolated static func mix(_ closed: Double, _ open: Double, _ spread: Double) -> Double { closed + (open - closed) * spread }
}

/// Places the cards by their distance from the front one. The size changes only with the front card's text: the room above
/// it is the open stack's however far back the reader is, so nothing around it moves.
struct ChatThoughtLayout: Layout {
    let position: Double, spread: Double
    let count: Int
    /// The first subview's thought.
    let oldest: Int
    let width: CGFloat, line: CGFloat

    /// How far above the front card's top a card `depth` behind it starts.
    static func rise(_ depth: Double, spread: Double) -> CGFloat {
        ChatThoughtCards.mix(6 * min(depth, 2), 32 * depth - 2.2 * depth * depth, spread)
    }
    static func room(count: Int, spread: Double) -> CGFloat {
        ChatThoughtCards.mix(rise(Double(min(2, count - 1)), spread: 0), rise(Double(min(4, count - 1)), spread: 1), spread)
    }

    private func height(_ subview: LayoutSubview) -> CGFloat {
        let whole = subview.sizeThatFits(.init(width: width, height: nil)).height, margin = 2 * ChatThoughtCards.margin.height
        func shown(_ lines: Int) -> CGFloat { min(whole, (line * CGFloat(lines)).rounded(.up) + margin) }
        return ChatThoughtCards.mix(shown(ChatThoughtCards.lines.closed), shown(ChatThoughtCards.lines.open), spread)
    }
    /// The front card's height, between two cards' while one takes the other's place.
    private func front(_ subviews: Subviews) -> CGFloat {
        guard !subviews.isEmpty else { return 0 }
        let low = min(subviews.count - 1, max(0, Int(position) - oldest)), high = min(subviews.count - 1, low + 1), part = position - floor(position)
        return ChatThoughtCards.mix(height(subviews[low]), part > 0 ? height(subviews[high]) : 0, part)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        CGSize(width: width, height: Self.room(count: count, spread: spread) + front(subviews))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let front = front(subviews), top = bounds.minY + Self.room(count: count, spread: spread)
        for (offset, subview) in subviews.enumerated() {
            let depth = position - Double(oldest + offset)
            // Behind the front one a card is its first line, never taller than what hides its foot.
            let strip = min(front, line + 2 * ChatThoughtCards.margin.height)
            let tall = depth <= 0 ? height(subview) : ChatThoughtCards.mix(height(subview), strip, min(1, depth))
            let y = depth <= 0 ? top + (front + 2) * -depth : top - Self.rise(depth, spread: spread)
            subview.place(at: CGPoint(x: bounds.minX, y: y), anchor: .topLeading, proposal: .init(width: width, height: tall))
        }
    }
}

/// The drag through an opened stack. It begins only for a vertical one with a thought that way: at either end the same drag
/// scrolls the thread, which waits for this to decide.
struct ChatThoughtPan: UIGestureRecognizerRepresentable {
    let room: (_ down: Bool) -> Bool
    let began: () -> Void
    let moved: (CGFloat) -> Void
    let ended: (CGFloat) -> Void

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer()
        pan.delegate = context.coordinator
        pan.allowedScrollTypesMask = .continuous
        context.coordinator.room = room
        return pan
    }

    func updateUIGestureRecognizer(_ recognizer: UIPanGestureRecognizer, context: Context) { context.coordinator.room = room }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
        switch recognizer.state {
        case .began: began()
        case .changed: moved(recognizer.translation(in: recognizer.view).y)
        case .ended: ended(recognizer.velocity(in: recognizer.view).y)
        case .cancelled, .failed: ended(0)
        default: break
        }
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        var room: (Bool) -> Bool = { _ in false }

        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
            let velocity = pan.velocity(in: pan.view)
            return abs(velocity.y) > abs(velocity.x) && room(velocity.y > 0)
        }
        func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldBeRequiredToFailBy other: UIGestureRecognizer) -> Bool {
            other is UIPanGestureRecognizer && other.view is UIScrollView
        }
    }
}
