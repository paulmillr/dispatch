import DispatchCore
import SwiftUI

/// iMessage's bubble (M4a, L2a): the user on the right in pink (the app tint with dark text in dark, a deeper pink with
/// white text in light), the agent on the left in grey; 20 pt corners with a 6 pt one at the speaker's side. Text only.
/// An agent's turn summary sits inside the bubble at its bottom right, where messengers put a message's time
/// (`MobileChatMarkdownView.corner`).
struct ChatBubble<Content: View>: View {
    enum Side { case user, agent }
    let side: Side
    var faded = false
    @ViewBuilder var content: Content
    @Environment(\.chatColumnWidth) private var column
    @Environment(\.chatMeasure) private var measure
    /// Settings' chat font and size (G3).
    @Environment(\.chatTypography) private var typography
    /// The scheme's colours (`ChatPalette`): fills, or for the night schemes hairlines.
    @Environment(\.chatPalette) private var palette

    var body: some View {
        let shape = UnevenRoundedRectangle(cornerRadii: side == .user
            ? .init(topLeading: 20, bottomLeading: 20, bottomTrailing: 6, topTrailing: 20)
            : .init(topLeading: 20, bottomLeading: 6, bottomTrailing: 20, topTrailing: 20), style: .continuous)
        let fill = side == .user ? palette.userFill.map { $0.opacity(faded ? 0.55 : 1) } : palette.agentFill
        let border = side == .user ? palette.userBorder : palette.agentBorder
        HStack(alignment: .bottom, spacing: 0) {
            if side == .user { Spacer(minLength: 0) }
            content
                .font(typography.body)
                .lineSpacing(typography.bodySpacing)
                .foregroundStyle(side == .user ? palette.userText : palette.ink)
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .background {
                    if let fill { shape.fill(fill) }
                    if let border { shape.strokeBorder(border.opacity(faded ? 0.55 : 1), lineWidth: 1) }
                }
                // The swipe's room for a reply's time beside it (`ChatRevealReceived`).
                .background {
                    if side == .agent {
                        GeometryReader { Color.clear.preference(key: ChatBubbleWidth.self, value: $0.size.width) }
                    }
                }
                // 78% of the column for the user, 86% for the agent (M4a), never past the readable measure (an iPad's
                // wide column); the bubble hugs shorter text.
                .frame(maxWidth: ChatMeasure.bubble(user: side == .user, column: column, measure: measure),
                       alignment: side == .user ? .trailing : .leading)
                .fixedSize(horizontal: false, vertical: true)
            if side == .agent { Spacer(minLength: 0) }
        }
    }
}

extension EnvironmentValues {
    /// The thread's text column (the screen less 16 pt each side), which bubble widths are a share of.
    @Entry var chatColumnWidth: CGFloat = 370
    /// The widest a bubble, a note or the queue card gets (`ChatMeasure`), at the text size.
    @Entry var chatMeasure: CGFloat = ChatMeasure.standard
}

/// The thread's readable measure, the Mac's: a bubble keeps to 80 characters of its text (`ChatTranscriptRow`'s
/// `bubbleWidth`, `ChatUserMessage.maxWidth`) plus its padding, on the speaker's side, and the thread is not centred.
/// A phone's column never reaches it (80 characters of callout is about 790 points), so there the phone's shares
/// decide; in an iPad's detail column it keeps lines readable where 86 % would run to a thousand points.
enum ChatMeasure {
    static let characters: CGFloat = 80
    /// The bubble's horizontal padding, both sides.
    static let padding: CGFloat = 28

    /// The measure at the default text size: 80 of the callout font's "0" (the Mac measures the same glyph), plus
    /// the padding. The thread scales it with Dynamic Type (`@ScaledMetric` relative to callout).
    static let standard: CGFloat = {
        let font = UIFont.preferredFont(forTextStyle: .callout,
                                        compatibleWith: UITraitCollection(preferredContentSizeCategory: .large))
        return (characters * ("0" as NSString).size(withAttributes: [.font: font]).width + padding).rounded()
    }()

    /// A bubble's widest: the phone's share of the column (78 % for the user, 86 % for the agent, M4a), capped.
    static func bubble(user: Bool, column: CGFloat, measure: CGFloat) -> CGFloat {
        min(column * (user ? 0.78 : 0.86), measure)
    }

    /// The queue card's width: 92 % of the column on a phone (M5c), the user's bubble's measure at most.
    static func queueCard(column: CGFloat, measure: CGFloat) -> CGFloat { min(column * 0.92, measure) }
}

/// The line under a bubble where iMessage puts "Delivered" (12 pt, the tertiary label: 30 % in both schemes, L2a).
struct ChatCaption: View {
    let text: String
    var trailing = false
    var body: some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(Color(uiColor: .tertiaryLabel))
            .padding(.horizontal, 6)
            .frame(maxWidth: .infinity, alignment: trailing ? .trailing : .leading)
    }
}

/// M4b: the agent asks in an ordinary bubble with the operation as a mono block; the answers are quick-reply chips on
/// the user's side. A chip sends its answer and becomes the user's reply; the caption counts the wait.
struct ChatApprovalView: View {
    let approval: MobileChatSession.Approval
    let answer: (ApprovalChoice) -> Void
    /// The chosen chip becomes the user's reply (`ChatAnswerMorph`).
    @Namespace private var replies
    @ReduceMotion private var reduceMotion
    /// Counts the answers given here, for their haptic.
    @State private var answered = 0

    var body: some View {
        let presentation = approval.interaction.approvalPresentation
        let header = approval.interaction.questions.first?.header ?? ""
        let toolTitle = approval.interaction.permission?.title
            ?? (header.isEmpty ? "" : header.hasSuffix("?") ? header : "Allow \(header)?")
        let visibleTitle = TextRendering.visible(toolTitle)
        VStack(spacing: 5) {
            ChatBubble(side: .agent) {
                VStack(alignment: .leading, spacing: 8) {
                    if !visibleTitle.isEmpty, visibleTitle != presentation.text {
                        Text(visibleTitle)
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                    }
                    Text(presentation.text)
                    if let code = presentation.code {
                        Text(code)
                            .font(.footnote.monospaced())
                            .lineSpacing(2)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color.approvalCode, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .textSelection(.enabled)
                    }
                }
            }
            if approval.pending.pending {
                TimelineView(.periodic(from: Ticks.anchor, by: 1)) { context in
                    ChatCaption(text: "Waiting · " + ChatTurnSummary.elapsed(context.date.timeIntervalSince(approval.arrived)))
                }
                ChatChips(choices: MobileChatSession.choices(for: approval.interaction), morph: reduceMotion ? nil : replies) { choice in
                    answer(choice)
                    answered += 1
                }
                .padding(.top, 2)
            } else if let chosen = approval.chosen {
                ChatBubble(side: .user) { Text(chosen.label).chatAnswerMorph(id: AnyHashable(chosen.id), in: reduceMotion ? nil : replies) }
                    .padding(.top, 3)
            } else if approval.pending.decision == .expired {
                ChatCaption(text: "No longer waiting · continue in Terminal if it still asks")
            }
        }
        // The card's own change, not the session's: the working row under the thread changes in the same update.
        .animation(ChatAnswerMorph.animation(reduceMotion: reduceMotion), value: approval.pending.pending)
        .sensoryFeedback(trigger: answered) { _, _ in approval.chosen?.role == .deny ? .impact(weight: .light) : .success }
    }
}

/// An answer's chip turning into the user's reply bubble as it is chosen: the chip's label and the reply's text share
/// a frame (`matchedGeometryEffect`), so the pill grows into the bubble while the other chips and the waiting line fade.
/// Nil namespace (Reduce Motion): the chips fade into the reply.
enum ChatAnswerMorph {
    static func animation(reduceMotion: Bool) -> Animation {
        reduceMotion ? .easeOut(duration: 0.15) : .snappy(duration: 0.35)
    }
}

extension View {
    @ViewBuilder func chatAnswerMorph(id: some Hashable, in namespace: Namespace.ID?) -> some View {
        if let namespace { matchedGeometryEffect(id: id, in: namespace) } else { self }
    }
}

/// Quick-reply chips, right-aligned and wrapping onto more lines when they do not fit (large text): grey glass, the
/// affirmative one in the app tint.
struct ChatChips: View {
    let choices: [ApprovalChoice]
    /// Where a chosen chip turns into the reply (`ChatAnswerMorph`).
    var morph: Namespace.ID? = nil
    let choose: (ApprovalChoice) -> Void
    var body: some View {
        ChatChipFlow {
            ForEach(choices) { choice in
                ChatChip(title: choice.label, prominent: choice.role == .allow,
                         hint: "Answers the agent’s request", morph: morph.map { (AnyHashable(choice.id), $0) }) { choose(choice) }
            }
        }
    }
}

struct ChatChip: View {
    let title: String
    var prominent = false
    var selected = false
    /// VoiceOver's hint: what choosing the chip does.
    var hint: String? = nil
    /// The reply its label turns into once chosen (`ChatAnswerMorph`).
    var morph: (id: AnyHashable, namespace: Namespace.ID)? = nil
    let action: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.subheadline.weight(.semibold))
                .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                .multilineTextAlignment(.center)
                .chatAnswerMorph(id: morph?.id ?? AnyHashable(title), in: morph?.namespace)
                .foregroundStyle(prominent || selected ? Color.onChatAccent : Color.primary)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .frame(minHeight: 36)
                .background {
                    if prominent || selected {
                        Capsule().fill(Color.chatAccent)
                    } else {
                        Capsule().fill(Color.chipFill)
                            .overlay(Capsule().strokeBorder(Color.chipBorder, lineWidth: 0.5))
                    }
                }
                .contentShape(.hoverEffect, Capsule())
                .hoverEffect(.highlight)
        }
        .buttonStyle(.plain)
        .accessibilityHint(hint ?? "")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// A question form from a helper interaction (`ClaudeQuestions`): the question in the agent's bubble, its options as
/// chips on the user's side, one question at a time; Submit sends the answers, Skip declines.
struct ChatQuestionFormView: View {
    let approval: MobileChatSession.Approval
    let submit: (_ skip: Bool) -> Void
    /// Send becomes the reply with the answers (`ChatAnswerMorph`).
    @Namespace private var replies
    @ReduceMotion private var reduceMotion
    /// Counts the forms sent or skipped here, for their haptic.
    @State private var submitted = 0
    private static let reply = "reply"

    private func finish(skip: Bool) {
        submit(skip)
        submitted += 1
    }

    var body: some View {
        if let draft = approval.pending.questionDraft {
            let question = draft.question
            let answered = draft.answer(question) != nil
            let last = draft.index + 1 == draft.questionnaire.questions.count
            VStack(spacing: 6) {
                ChatBubble(side: .agent) {
                    VStack(alignment: .leading, spacing: 4) {
                        if !question.header.isEmpty {
                            Text(question.header).font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                        }
                        Text(question.text)
                        if approval.pending.pending {
                            ChatQuestionOptionDetails(options: question.options)
                            let chosen = draft.usingCustom.contains(question.id) ? [] : draft.selected[question.id, default: []]
                            if let preview = question.options.first(where: { chosen.contains($0.label) && $0.preview?.isEmpty == false })?.preview {
                                ChatQuestionDetail(text: preview)
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 8)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .background(Color.approvalCode, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                                    .padding(.top, 4)
                            }
                        }
                    }
                }
                if approval.pending.pending {
                    ChatChipFlow {
                        ForEach(question.options) { option in
                            ChatChip(title: option.label, selected: draft.isSelected(option.label, in: question),
                                     hint: "Selects this answer") {
                                draft.select(option.label)
                            }
                        }
                    }
                    TextField("Or type your own answer", text: Binding(
                        get: { draft.custom[question.id, default: ""] }, set: { draft.type($0) }), axis: .vertical)
                        .textFieldStyle(.roundedBorder)
                        .id(question.id)
                    HStack(spacing: 8) {
                        Spacer(minLength: 0)
                        if draft.actions.canGoBack { ChatChip(title: "Back", action: draft.back) }
                        ChatChip(title: "Skip") { finish(skip: true) }
                        ChatChip(title: last ? "Send" : "Next", prominent: answered,
                                 morph: last && !reduceMotion ? (AnyHashable(Self.reply), replies) : nil) {
                            if last { finish(skip: false) } else { draft.next() }
                        }
                        .disabled(last ? !draft.actions.canSubmit : !draft.actions.canGoNext)
                    }
                } else if let answers = approval.pending.answers {
                    ChatBubble(side: .user) {
                        Text(approval.interaction.questions.compactMap { answers[$0.id] }.joined(separator: "\n"))
                            .chatAnswerMorph(id: AnyHashable(Self.reply), in: reduceMotion ? nil : replies)
                    }
                } else {
                    ChatCaption(text: approval.pending.decision == .deny ? "Skipped" : "No longer waiting", trailing: true)
                }
            }
            .animation(ChatAnswerMorph.animation(reduceMotion: reduceMotion), value: approval.pending.pending)
            .sensoryFeedback(trigger: submitted) { _, _ in approval.pending.answers == nil ? .impact(weight: .light) : .success }
        }
    }
}

/// A side question (`ChatSideQuestion`): options as chips or a typed answer; Send or Skip.
struct ChatSideQuestionView: View {
    @Bindable var question: ChatSideQuestion
    let submit: (Bool) -> Void

    var body: some View {
        VStack(spacing: 6) {
            ChatBubble(side: .agent) {
                VStack(alignment: .leading, spacing: 4) {
                    if !question.question.header.isEmpty {
                        Text(question.question.header).font(.footnote.weight(.semibold)).foregroundStyle(.secondary)
                    }
                    Text(question.question.question)
                    if !question.submitted, let options = question.question.options {
                        ChatQuestionOptionDetails(options: options.map { .init(label: $0.label, description: $0.description, preview: nil) })
                    }
                }
            }
            if let options = question.question.options, !options.isEmpty {
                ChatChipFlow {
                    ForEach(options) { option in
                        ChatChip(title: option.label, selected: question.isSelected(option.label, in: question.question),
                                 hint: "Selects this answer") {
                            question.select(option.label)
                        }
                    }
                }
            }
            if question.question.allowsCustom {
                Group {
                    if question.question.isSecret {
                        SecureField("Answer", text: Binding(get: { question.custom[question.question.id] ?? "" }, set: { question.type($0) }))
                    } else {
                        TextField("Answer", text: Binding(get: { question.custom[question.question.id] ?? "" }, set: { question.type($0) }), axis: .vertical)
                    }
                }
                .textFieldStyle(.roundedBorder)
            }
            if let error = question.submissionError { ChatCaption(text: error, trailing: true) }
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                if question.index > 0 { ChatChip(title: "Back", action: question.back) }
                ChatChip(title: "Skip") { submit(true) }.disabled(!question.canSubmit(skip: true))
                if question.index + 1 < question.questions.count {
                    ChatChip(title: "Next", prominent: question.actions.canGoNext, action: question.next)
                        .disabled(!question.actions.canGoNext)
                } else {
                    ChatChip(title: "Send", prominent: question.complete) { submit(false) }.disabled(!question.canSubmit(skip: false))
                }
            }
        }
        .disabled(!question.actions.canEdit)
    }
}

/// The options' descriptions under the question, label over description, for the options that have one; the chips
/// below only carry the labels.
struct ChatQuestionOptionDetails: View {
    let options: [ClaudeQuestions.Option]
    var body: some View {
        let described = options.filter { !$0.description.isEmpty }
        if !described.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(described) { option in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(option.label).font(.footnote.weight(.semibold))
                        ChatQuestionDetail(text: option.description).foregroundStyle(.secondary)
                    }
                }
            }
            .padding(.top, 4)
        }
    }
}

/// An option's description or preview in mono, since agents draw layouts in them. Large ones (several lines, or longer
/// than a couple of lines of footnote) drop to 8 pt, scaled with Dynamic Type, so a layout's lines fit the bubble; a
/// multi-line one scrolls sideways rather than wrapping its columns.
struct ChatQuestionDetail: View {
    let text: String
    @ScaledMetric(relativeTo: .caption2) private var largeSize: CGFloat = 8

    static func isLarge(_ text: String) -> Bool { text.contains("\n") || text.count > 120 }

    var body: some View {
        let font = Self.isLarge(text) ? Font.system(size: largeSize, design: .monospaced) : .footnote.monospaced()
        if text.contains("\n") {
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text).font(font).lineSpacing(1).fixedSize().textSelection(.enabled)
            }
        } else {
            Text(text).font(font).lineSpacing(1).textSelection(.enabled)
        }
    }
}

/// Chips that wrap onto more lines, aligned to the user's side.
struct ChatChipFlow: Layout {
    var spacing: CGFloat = 8
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews)
        return CGSize(width: proposal.width ?? rows.map(\.width).max() ?? 0,
                      height: rows.map(\.height).reduce(0, +) + spacing * CGFloat(max(0, rows.count - 1)))
    }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for row in arrange(width: bounds.width, subviews) {
            var x = bounds.maxX - row.width
            for index in row.items {
                let proposal = Self.proposal(subviews[index], width: bounds.width)
                let size = subviews[index].sizeThatFits(proposal)
                subviews[index].place(at: CGPoint(x: x, y: y), proposal: proposal)
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }
    /// A chip as wide as it likes, or the row's width when that is less (it wraps its title then).
    private static func proposal(_ subview: LayoutSubview, width: CGFloat) -> ProposedViewSize {
        subview.sizeThatFits(.unspecified).width > width ? ProposedViewSize(width: width, height: nil) : .unspecified
    }
    private func arrange(width: CGFloat, _ subviews: Subviews) -> [(items: [Int], width: CGFloat, height: CGFloat)] {
        var rows: [(items: [Int], width: CGFloat, height: CGFloat)] = []
        for (index, subview) in subviews.enumerated() {
            let size = subview.sizeThatFits(Self.proposal(subview, width: width))
            if let last = rows.last, last.width + spacing + size.width <= width {
                rows[rows.count - 1].items.append(index)
                rows[rows.count - 1].width += spacing + size.width
                rows[rows.count - 1].height = max(last.height, size.height)
            } else { rows.append(([index], size.width, size.height)) }
        }
        return rows
    }
}

/// The agent's thoughts since its last message, in one outlined bubble. While it works the bubble says the current one,
/// which the next replaces, over the edges of the ones before it; afterwards, how many there were. A tap lists them all.
struct ChatThoughtBubble: View {
    let thoughts: ChatThoughts
    /// The agent works on: the current thought shows.
    let live: Bool
    let open: Bool
    let toggle: () -> Void
    @Environment(\.chatColumnWidth) private var column
    @Environment(\.chatMeasure) private var measure
    @Environment(\.chatPalette) private var palette
    @ReduceMotion private var reduceMotion
    /// How far one bubble of the stack shows above the next, and how much narrower it is on each side.
    private static let step: CGFloat = 6, inset: CGFloat = 9

    private var shape: UnevenRoundedRectangle {
        UnevenRoundedRectangle(cornerRadii: .init(topLeading: 20, bottomLeading: 6, bottomTrailing: 20, topTrailing: 20), style: .continuous)
    }
    /// The bubbles that show behind the current one: at most two, however many thoughts came before.
    private var behind: Int { live && !open ? min(2, thoughts.items.count - 1) : 0 }

    var body: some View {
        HStack(spacing: 0) {
            Button(action: toggle) {
                content
                    .font(.footnote)
                    .foregroundStyle(palette.muted)
                    .multilineTextAlignment(.leading)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background { card(depth: 0) }
                    .background {
                        ForEach((0..<behind).reversed(), id: \.self) { index in
                            card(depth: index + 1)
                                .padding(.horizontal, Self.inset * CGFloat(index + 1))
                                .offset(y: -Self.step * CGFloat(index + 1))
                        }
                    }
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(label)
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            .accessibilityHint(open ? "Hides the thoughts before" : "Shows every thought")
            .accessibilityIdentifier("chat-thoughts")
            .frame(maxWidth: ChatMeasure.bubble(user: false, column: column, measure: measure), alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.top, Self.step * CGFloat(behind))
        .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: thoughts.items.last?.id)
        .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: open)
    }

    /// One bubble of the stack, opaque so the ones behind show only their edges, each fainter than the one before it.
    private func card(depth: Int) -> some View {
        shape.fill(palette.canvas).overlay { shape.strokeBorder(palette.muted.opacity(0.5 - 0.08 * Double(depth)), lineWidth: 1) }
    }

    @ViewBuilder private var content: some View {
        if open {
            VStack(alignment: .leading, spacing: 8) {
                caption
                ForEach(thoughts.items) { thought in Text(Self.text(thought.text)) }
            }
        } else if live, let current = thoughts.items.last {
            Text(Self.text(current.text)).lineLimit(3)
                .id(current.id)
                // The one before goes at once: two texts never lie over each other.
                .transition(.asymmetric(insertion: .opacity, removal: .identity))
        } else {
            caption
        }
    }

    private var caption: some View {
        HStack(spacing: 5) {
            Image(systemName: ChatStep.Kind.think.symbol).font(.caption2)
            Text(Self.count(thoughts, live: live))
            Image(systemName: "chevron.down").font(.caption2.weight(.semibold)).rotationEffect(.degrees(open ? 180 : 0))
        }
        .font(.caption)
        .foregroundStyle(palette.muted.opacity(0.8))
    }

    private var label: String {
        guard live, let current = thoughts.items.last else { return Self.count(thoughts, live: false) }
        let earlier = thoughts.items.count - 1
        return "Thinking: " + Self.text(current.text) + (earlier > 0 ? ". \(earlier) earlier" : "")
    }

    /// "4 thoughts · 1m 8s"; without the time while the agent works.
    static func count(_ thoughts: ChatThoughts, live: Bool) -> String {
        [ChatTurnSummary.count(thoughts.items.count, "thought"), live ? nil : ChatTranscript.summaryElapsed(thoughts.elapsed)]
            .compactMap { $0 }.joined(separator: " · ")
    }

    /// A thought as running text: its lines joined, without Markdown's code and bold marks.
    static func text(_ text: String) -> String {
        text.split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }.joined(separator: " ")
            .replacingOccurrences(of: "`", with: "").replacingOccurrences(of: "**", with: "")
    }
}
