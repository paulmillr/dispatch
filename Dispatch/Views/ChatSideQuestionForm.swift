import SwiftUI

struct ChatSideQuestionForm: View {
    @Environment(\.chatTheme) private var theme
    @Bindable var request: ChatSideQuestion
    /// The asking agent's name, as the helper reports it.
    var agent = "Codex"
    let submit: (_ skip: Bool) -> Void
    /// The main chat's question (not a side conversation's): its terminal shows the same question.
    var openTerminal: (() -> Void)? = nil
    /// Below the main chat, the panel takes only the question's height (up to its frame); in the side sheet it fills.
    var fitsContent = false
    @FocusState private var customFocused: Bool
    @State private var choiceFocused: String?
    @FocusState private var formFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ChatQuestionHeader(agent: agent, index: request.index, count: request.questions.count)
            if fitsContent {
                // The question's own height while it fits the frame given; a scroll view only past it.
                ViewThatFits(in: .vertical) {
                    fields
                    ScrollView { fields }.id(request.question.id)
                }
            } else {
                ScrollView { fields }.id(request.question.id)
            }
            if let error = request.submissionError {
                Text(error).foregroundStyle(theme.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .accessibilityIdentifier("chat-side-question-error")
            }
            HStack(spacing: 10) {
                if request.index > 0 { Button("Back", action: request.back) }
                if request.index + 1 < request.questions.count {
                    Button { request.next() } label: { ApprovalKeyLabel(title: "Next", key: keys ? "⏎" : nil) }
                        .disabled(!request.actions.canGoNext).accessibilityLabel("Next")
                } else {
                    Button { submit(false) } label: { ApprovalKeyLabel(title: "Send Answers", key: keys ? "⏎" : nil) }
                        .disabled(!request.canSubmit(skip: false))
                        .accessibilityLabel("Send Answers").accessibilityIdentifier("chat-side-question-submit")
                }
                Button { submit(true) } label: { ApprovalKeyLabel(title: "Skip", key: keys && skipsOnEscape ? "⎋" : nil) }
                    .disabled(!request.canSubmit(skip: true)).accessibilityLabel("Skip")
                if let openTerminal { Button("Open in Terminal", action: openTerminal) }
                if request.submitted { ProgressView().controlSize(.mini) }
            }.buttonStyle(ApprovalButtonStyle())
        }.font(theme.typography.detail).padding(10).chatPanel()
            .disabled(!request.actions.canEdit)
            .modifier(ChatQuestionNavigation(
                index: request.index,
                options: (request.question.options ?? []).map(\.label),
                multiple: request.question.multiple,
                isSelected: { request.isSelected($0, in: request.question) },
                select: { request.select($0) },
                advance: advance,
                canSkipOnEscape: skipsOnEscape && request.canSubmit(skip: true),
                skip: { submit(true) },
                focusCustomWhenEmpty: true,
                customFocused: $customFocused,
                formFocused: $formFocused,
                choiceFocused: $choiceFocused
            ))
            .accessibilityIdentifier("chat-side-question-form")
    }

    /// The form has the keys: its buttons show them.
    private var keys: Bool { formFocused || customFocused }
    private var skipsOnEscape: Bool {
        !request.questions.contains { request.answer($0) != nil || !(request.custom[$0.id] ?? "").isEmpty }
    }
    private func advance() { request.advance(submit: submit) }
    private var fields: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(request.question.question).font(theme.typography.body).textSelection(.enabled)
            ForEach(request.question.options ?? []) { option in
                ChatQuestionOptionButton(label: option.label, description: option.description,
                                         chosen: request.isSelected(option.label, in: request.question), style: .panel) {
                    request.select(option.label)
                }
            }
            if request.question.allowsCustom {
                Group {
                    if request.question.isSecret {
                        SecureField("Your answer", text: answerBinding)
                    } else {
                        TextField("Or type your own answer", text: answerBinding, axis: .vertical).lineLimit(1...4)
                    }
                }.textFieldStyle(.plain).focused($customFocused).onSubmit { advance() }.padding(9).chatPanel()
                    .accessibilityIdentifier("chat-side-question-custom")
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private var answerBinding: Binding<String> {
        Binding(get: { request.custom[request.question.id, default: ""] }, set: { request.type($0) })
    }
}
