import SwiftUI

struct ChatQuestionForm: View {
    @Environment(\.chatTheme) private var theme
    @Bindable var draft: ClaudeQuestionDraft
    /// The asking agent's name as reported (helper launch label or legacy adapter title).
    var agent = "Claude Code"
    let submit: () -> Void
    let skip: () -> Void
    var openTerminal: (() -> Void)? = nil
    var scrollAnswers = false
    @FocusState private var customFocused: Bool
    @State private var choiceFocused: String?
    @FocusState private var formFocused: Bool
    private var question: ClaudeQuestions.Question { draft.question }
    private var index: Int { draft.index }
    private var questions: ClaudeQuestions { draft.questionnaire }
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ChatQuestionHeader(agent: agent, index: index, count: questions.questions.count)
            if scrollAnswers { ScrollView { answerFields }.id(question.id) }
            else { answerFields }
            HStack(spacing: 8) {
                if index > 0 { Button("Back", action: draft.back).buttonStyle(ApprovalButtonStyle()).accessibilityIdentifier("claude-question-back") }
                if index + 1 < questions.questions.count {
                    Button { draft.next() } label: { ApprovalKeyLabel(title: "Next", key: keys ? "⏎" : nil) }
                        .buttonStyle(ApprovalButtonStyle(primary: true)).disabled(draft.answer(question) == nil)
                        .accessibilityLabel("Next").accessibilityIdentifier("claude-question-next")
                } else {
                    Button { submit() } label: { ApprovalKeyLabel(title: "Send Answers", key: keys ? "⏎" : nil) }
                        .buttonStyle(ApprovalButtonStyle(primary: true))
                        .disabled(!draft.actions.canSubmit).accessibilityLabel("Send Answers").accessibilityIdentifier("claude-question-submit")
                }
                Button { skip() } label: { ApprovalKeyLabel(title: "Skip", key: keys && skipsOnEscape ? "⎋" : nil) }
                    .buttonStyle(ApprovalButtonStyle()).accessibilityLabel("Skip")
                if let openTerminal { Button("Open in Terminal", action: openTerminal).buttonStyle(ApprovalButtonStyle()) }
            }
        }.font(theme.typography.detail).accessibilityIdentifier("claude-question-form")
            .modifier(ChatQuestionNavigation(
                index: index,
                options: question.options.map(\.label),
                multiple: question.multiple,
                isSelected: { draft.isSelected($0, in: question) },
                select: { draft.select($0) },
                advance: advance,
                canSkipOnEscape: skipsOnEscape,
                skip: skip,
                focusCustomWhenEmpty: false,
                customFocused: $customFocused,
                formFocused: $formFocused,
                choiceFocused: $choiceFocused
            ))
    }
    /// The form has the keys (it took focus from the composer): its buttons show them.
    private var keys: Bool { formFocused || customFocused }
    private var skipsOnEscape: Bool { draft.answers.isEmpty && !draft.custom.values.contains { !$0.isEmpty } }
    private func advance() {
        if draft.actions.canGoNext { draft.next() } else if draft.actions.canSubmit { submit() }
    }
    private var answerFields: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(question.text).font(theme.typography.body).foregroundStyle(theme.ink).textSelection(.enabled)
            if question.multiple { Text("Choose any that apply").foregroundStyle(theme.muted) }
            ForEach(question.options) { option in
                let chosen = draft.isSelected(option.label, in: question)
                ChatQuestionOptionButton(label: option.label, description: option.description, chosen: chosen, style: .tinted) {
                    draft.select(option.label)
                }
                .accessibilityIdentifier("claude-question-option-\(index)-\(option.label)")
                if let preview = option.preview, chosen {
                    ScrollView { Text(preview).font(theme.typography.codeDetail).foregroundStyle(theme.muted).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 140)
                }
            }
            TextField("Or type your own answer", text: Binding(get: { draft.custom[question.id, default: ""] }, set: { value in
                draft.type(value)
            }), axis: .vertical)
                .textFieldStyle(.plain).lineLimit(1...4).focused($customFocused).onSubmit { advance() }.padding(9)
                .background(theme.window, in: RoundedRectangle(cornerRadius: 5))
                .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(draft.usingCustom.contains(question.id) ? theme.accent : theme.border))
                .accessibilityIdentifier("claude-question-custom-\(index)")
        }
    }
}

struct ChatQuestionHeader: View {
    @Environment(\.chatTheme) private var theme
    let agent: String
    let index: Int
    let count: Int

    var body: some View {
        HStack {
            Label("\(agent) has a question", systemImage: "questionmark.bubble").foregroundStyle(theme.accent)
            Spacer()
            Text("\(index + 1) of \(count)").foregroundStyle(theme.muted)
        }
    }
}

struct ChatQuestionOptionButton: View {
    enum Style { case tinted, panel }
    @Environment(\.chatTheme) private var theme
    let label: String
    let description: String
    let chosen: Bool
    let style: Style
    let action: () -> Void
    /// A side question's options can differ only in their descriptions, so VoiceOver reads them too.
    private var spoken: String { style == .panel && !description.isEmpty ? "\(label), \(description)" : label }

    var body: some View {
        Button(action: action) {
            let row = HStack(alignment: .top, spacing: 8) {
                Image(systemName: chosen ? "checkmark.circle.fill" : "circle").foregroundStyle(chosen ? theme.accent : theme.muted)
                VStack(alignment: .leading, spacing: 3) {
                    Text(label).foregroundStyle(theme.ink)
                    if !description.isEmpty { Text(description).font(theme.typography.codeDetail).foregroundStyle(theme.muted) }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            switch style {
            case .tinted:
                row.padding(9).contentShape(Rectangle())
                    .background(chosen ? theme.accent.opacity(0.08) : .clear, in: RoundedRectangle(cornerRadius: 5))
                    .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(chosen ? theme.accent.opacity(0.5) : theme.border))
            case .panel:
                row.padding(8).contentShape(Rectangle()).chatPanel()
            }
        }.buttonStyle(.plain).accessibilityLabel(spoken).accessibilityAddTraits(chosen ? .isSelected : [])
    }
}

struct ChatQuestionNavigation: ViewModifier {
    let index: Int
    let options: [String]
    let multiple: Bool
    let isSelected: (String) -> Bool
    let select: (String) -> Void
    let advance: () -> Void
    let canSkipOnEscape: Bool
    let skip: () -> Void
    let focusCustomWhenEmpty: Bool
    var customFocused: FocusState<Bool>.Binding
    var formFocused: FocusState<Bool>.Binding
    @Binding var choiceFocused: String?

    func body(content: Content) -> some View {
        content
            .focusable().focused(formFocused)
            // Return (or ⌘⏎) is the default button: Next, then Send Answers on the last question.
            .onKeyPress(.return, phases: .down) { event in
                guard event.modifiers.isEmpty || event.modifiers == .command else { return .ignored }
                advance(); return .handled
            }
            // Esc is Skip while nothing is answered, so it never throws typed or chosen answers away.
            .onExitCommand { if canSkipOnEscape { skip() } }
            .onKeyPress(.space, phases: .down) { _ in
                guard !customFocused.wrappedValue, let choiceFocused else { return .ignored }
                select(choiceFocused); return .handled
            }
            .onKeyPress(.upArrow, phases: .down) { moveChoice(-1, event: $0) }
            .onKeyPress(.downArrow, phases: .down) { moveChoice(1, event: $0) }
            .task { await Task.yield(); restoreFocus() }
            .onChange(of: index) { _, _ in restoreFocus() }
    }

    private func restoreFocus() {
        let choice = options.first(where: isSelected) ?? options.first
        choiceFocused = choice
        let focusCustom = focusCustomWhenEmpty && choice == nil
        customFocused.wrappedValue = focusCustom
        formFocused.wrappedValue = !focusCustom
    }

    private func moveChoice(_ delta: Int, event: KeyPress) -> KeyPress.Result {
        guard !customFocused.wrappedValue, event.modifiers.isEmpty, !options.isEmpty else { return .ignored }
        let current = options.firstIndex { $0 == choiceFocused } ?? 0
        let next = options[max(0, min(options.count - 1, current + delta))]
        choiceFocused = next
        if !multiple { select(next) }
        return .handled
    }
}
