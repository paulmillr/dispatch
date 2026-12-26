import DispatchCore
import Foundation
import Observation

/// A request belongs to one conversation and turn. Answers are keyed by the
/// protocol's question IDs, so repeated question text cannot mix up replies.
@MainActor @Observable
final class ChatSideQuestion: Identifiable {
    struct Option: Identifiable {
        let label: String
        let description: String
        var id: String { label }
    }
    struct Question: Identifiable {
        let id: String
        let header: String
        let question: String
        let isOther: Bool
        let isSecret: Bool
        let options: [Option]?
        /// Several options may be chosen (`HelperChat.Question.multiple`), for surfaces that render the question
        /// themselves (the iPhone's watch bridge); `select` reads the interaction's own flag.
        var multiple = false
        var allowsCustom: Bool { isOther || options?.isEmpty != false }
    }
    let id: String
    let threadID: String
    let questions: [Question]
    let blocking: Bool
    @ObservationIgnored private let interaction: HelperChat.Interaction
    var selections: [String: Set<String>] = [:]
    var index = 0
    var selected: [String: String] = [:]
    var custom: [String: String] = [:]
    var usingCustom: Set<String> = []
    var submitted = false
    var submissionError: String?
    var submissionUncertain = false
    var question: Question { questions[index] }

    init?(interaction: HelperChat.Interaction, session: String) {
        guard !interaction.questions.isEmpty else { return nil }
        self.interaction = interaction
        id = interaction.id
        threadID = session
        blocking = interaction.blocking
        questions = interaction.questions.map {
            Question(id: $0.id, header: $0.header, question: $0.text, isOther: $0.custom,
                     isSecret: $0.secret, options: $0.options.map {
                         Option(label: $0.label, description: $0.detail ?? "")
                     }, multiple: $0.multiple)
        }
    }

    func select(_ label: String) {
        guard actions.canEdit, question.options?.contains(where: { $0.label == label }) == true else { return }
        if question.multiple {
            selections[question.id] = ChatQuestionPolicy.selecting(label, in: selections[question.id, default: []], multiple: true)
            usingCustom.remove(question.id)
            return
        }
        selected[question.id] = label; usingCustom.remove(question.id)
    }
    func type(_ text: String) {
        guard actions.canEdit, question.allowsCustom else { return }
        custom[question.id] = text; usingCustom.insert(question.id)
    }
    func answer(_ question: Question) -> String? {
        if usingCustom.contains(question.id), question.allowsCustom {
            return ChatQuestionPolicy.customAnswer(custom[question.id], byteLimit: 16_384)
        }
        if let labels = selections[question.id], !labels.isEmpty {
            return (question.options ?? []).filter { labels.contains($0.label) }.map(\.label).joined(separator: ", ")
        }
        guard let label = selected[question.id], question.options?.contains(where: { $0.label == label }) == true else { return nil }
        return label
    }
    var answers: [String: HelperChat.Answer]? {
        var result: [String: HelperChat.Answer] = [:]
        for question in interaction.questions {
            if usingCustom.contains(question.id) {
                guard let form = questions.first(where: { $0.id == question.id }), form.allowsCustom,
                      let text = answer(form) else { return nil }
                result[question.id] = .text(text)
            } else {
                let labels = selections[question.id] ?? selected[question.id].map { Set([$0]) } ?? []
                let indices = question.options.indices.filter { labels.contains(question.options[$0].label) }
                guard !indices.isEmpty else { return nil }
                result[question.id] = .options(indices)
            }
        }
        return result
    }
    var complete: Bool {
        answers != nil
    }
    /// Wire answers for submitting or skipping this question form.
    func wireAnswers(skip: Bool) -> [String: HelperChat.Answer] {
        skip ? Dictionary(questions.map { ($0.id, .skip) }, uniquingKeysWith: { first, _ in first }) : answers ?? [:]
    }
    var actions: ChatQuestionPolicy.Actions {
        .init(index: index, count: questions.count, answered: answer(question) != nil, complete: complete,
              submitted: submitted, uncertain: submissionUncertain)
    }
    func back() { if actions.canGoBack { index -= 1 } }
    func next() { if actions.canGoNext { index += 1 } }
    /// Return's (and ⌘⏎'s) default: the next question, then the answers (`submit(false)`) on the last one. False when
    /// neither can go.
    @discardableResult func advance(submit: (_ skip: Bool) -> Void) -> Bool {
        if actions.canGoNext { next(); return true }
        guard canSubmit(skip: false) else { return false }
        submit(false); return true
    }
    func isSelected(_ label: String, in question: Question) -> Bool {
        let labels = selections[question.id] ?? selected[question.id].map { Set([$0]) } ?? []
        return ChatQuestionPolicy.isSelected(label, selected: labels, usingCustom: usingCustom.contains(question.id))
    }
    /// An unanswered delivery must be resolved by the helper before the same request can be sent again.
    func canSubmit(skip: Bool) -> Bool {
        skip ? actions.canSkip : actions.canSubmit
    }
    func summary(skip: Bool) -> String {
        questions.map { question in
            question.question + "\n" + (skip ? "Skipped" : question.isSecret ? "Private answer sent" : answer(question) ?? "")
        }.joined(separator: "\n\n")
    }
    func clearAnswers() {
        selected = [:]; custom = [:]; usingCustom = []
        selections = [:]
    }

    /// Synchronously snapshots wire answers and marks this question submitted before launching the async RPC,
    /// preventing double-submission and preserving synchronous `submitted` state checks (e.g., Watch replies).
    func beginSubmit(skip: Bool) -> [String: HelperChat.Answer] {
        let answers = wireAnswers(skip: skip)
        submitted = true
        return answers
    }

    /// Sends pre-snapshotted `answers` (from `beginSubmit(skip:)`) via `send`; clears local answers on success, or
    /// restores editable state with uncertainty/error details on failure.
    func submit(
        answers: [String: HelperChat.Answer],
        send: @escaping @MainActor ([String: HelperChat.Answer]) async throws -> HelperChat.Sent,
        stillActive: @escaping @MainActor () -> Bool,
        explain: @MainActor (any Error) -> String = { $0.localizedDescription },
        onError: @MainActor (any Error) -> Void = { _ in }
    ) async -> String? {
        var started = false
        do {
            try Task.checkCancellation()
            guard stillActive() else { return nil }
            started = true
            let sent = try await send(answers)
            try sent.confirmed()
            guard stillActive() else { return nil }
            clearAnswers()
            return nil
        } catch {
            onError(error)
            guard stillActive() else { return nil }
            submitted = false
            submissionUncertain = ChatInputNotSent.deliveryUncertain(error, started: started)
            let message = explain(error)
            submissionError = message
            return message
        }
    }
}
