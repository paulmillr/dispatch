import Foundation

/// Choice state is kept separately from the display answer, whose labels may themselves contain commas.
public enum ChatQuestionPolicy {
    public static func isSelected(_ label: String, selected: Set<String>, usingCustom: Bool) -> Bool {
        !usingCustom && selected.contains(label)
    }

    public static func selecting(_ label: String, in selected: Set<String>, multiple: Bool) -> Set<String> {
        guard multiple else { return [label] }
        var result = selected
        if !result.insert(label).inserted { result.remove(label) }
        return result
    }

    public static func customAnswer(_ text: String?, byteLimit: Int) -> String? {
        guard let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              text.utf8.count <= byteLimit, !text.unicodeScalars.contains(where: { $0.value == 0 }) else { return nil }
        return text
    }

    public struct Actions: Sendable {
        public let index: Int
        public let count: Int
        public let answered: Bool
        public let complete: Bool
        public var submitted: Bool
        public var uncertain: Bool

        public init(index: Int, count: Int, answered: Bool, complete: Bool, submitted: Bool = false, uncertain: Bool = false) {
            self.index = index
            self.count = count
            self.answered = answered
            self.complete = complete
            self.submitted = submitted
            self.uncertain = uncertain
        }

        public var canEdit: Bool { !submitted && !uncertain }
        public var canGoBack: Bool { canEdit && index > 0 }
        public var canGoNext: Bool { canEdit && answered && index + 1 < count }
        public var canSubmit: Bool { canEdit && complete }
        public var canSkip: Bool { canEdit }
    }
}
