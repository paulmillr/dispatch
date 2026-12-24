import Foundation

/// The words of the uncommitted changes and the diff header (F3a), kept apart from the views so they are tested as text.
public enum GitChangesText {
    /// "main", or "detached at 3f2c1a0" on a detached HEAD: the Changes and Commits headers and the Files footer all
    /// name the checkout this way.
    public static func branch(_ status: GitStatus) -> String {
        if let branch = status.branch { return branch }
        return status.head.map { "detached at \(String($0.prefix(7)))" } ?? "detached HEAD"
    }

    /// "showing the first 2,000" after the counts of a status cut at the helper's bound.
    public static func truncated(_ status: GitStatus) -> String {
        "showing the first \(FilesFormatting.count(status.changes.count))"
    }

    /// "Staged", "Unstaged", "Untracked".
    public static func title(_ area: GitChangeArea) -> String {
        switch area {
        case .staged: "Staged"
        case .unstaged: "Unstaged"
        case .untracked: "Untracked"
        }
    }

    /// A change's rename or copy transition (`"src/old.ts → src/new.ts"`), nil for other changes.
    private static func transition(_ change: GitChange) -> String? {
        guard let oldPath = change.oldPath, change.kind == .renamed || change.kind == .copied else { return nil }
        return "\(oldPath) → \(change.path)"
    }

    /// A change's full path, or for a rename or copy "src/old.ts → src/new.ts".
    public static func path(_ change: GitChange) -> String {
        transition(change) ?? change.path
    }

    /// The folder line under a change's name: its folder, or for a rename or copy "src/old.ts → src/new.ts".
    public static func folder(_ change: GitChange) -> String {
        transition(change) ?? change.folder
    }

    /// A fold's or a gap's "1 unmodified line", "6 unmodified lines".
    public static func unmodified(_ count: Int) -> String {
        "\(FilesFormatting.count(count)) unmodified \(count == 1 ? "line" : "lines")"
    }

    /// "+8 −5", "+3", "−2", "0": what the row and the totals show. Nil before the counts load.
    public static func counts(additions: Int?, deletions: Int?) -> (plus: String?, minus: String?)? {
        guard additions != nil || deletions != nil else { return nil }
        let plus = additions.flatMap { $0 > 0 ? "+\(FilesFormatting.count($0))" : nil }
        let minus = deletions.flatMap { $0 > 0 ? "−\(FilesFormatting.count($0))" : nil }
        return (plus, minus)
    }

    /// "binary · 48 KB → 51 KB", "binary · 51 KB" (added), "binary · 48 KB → deleted", or "binary" without sizes.
    public static func binary(old: UInt64?, new: UInt64?, kind: GitChangeKind? = nil, label: String = "binary") -> String {
        switch (old, new) {
        case let (old?, new?) where kind == .added && old == 0: return "\(label) · \(FilesFormatting.size(new))"
        case let (old?, new?) where kind == .deleted && new == 0: return "\(label) · \(FilesFormatting.size(old)) → deleted"
        case let (old?, new?): return "\(label) · \(FilesFormatting.size(old)) → \(FilesFormatting.size(new))"
        case let (nil, new?): return "\(label) · \(FilesFormatting.size(new))"
        case let (old?, nil): return "\(label) · \(FilesFormatting.size(old)) → deleted"
        case (nil, nil): return label
        }
    }

    /// The changes in list order: staged, unstaged, untracked, each as the status lists them.
    public static func ordered(_ status: GitStatus) -> [GitChange] {
        GitChangeArea.allCases.flatMap { status.changes(in: $0) }
    }

    /// The selection after ↑ (-1) or ↓ (+1), clamped at the ends; the first change when nothing is selected.
    public static func moved(_ selection: String?, by delta: Int, in changes: [GitChange]) -> String? {
        guard !changes.isEmpty else { return nil }
        guard let selection, let index = changes.firstIndex(where: { $0.id == selection }) else {
            return delta < 0 ? changes.last?.id : changes.first?.id
        }
        return changes[min(max(index + delta, 0), changes.count - 1)].id
    }

    /// What stays selected when the status changes under the list: the same change; else the same path in another
    /// area (`git add` moved it from Unstaged to Staged); else the change now where it was; else the first.
    public static func reconciled(_ selection: String?, previous: [GitChange], current: [GitChange]) -> String? {
        guard !current.isEmpty else { return nil }
        guard let selection else { return current.first?.id }
        if current.contains(where: { $0.id == selection }) { return selection }
        if let old = previous.first(where: { $0.id == selection }) {
            if let moved = current.first(where: { $0.path == old.path }) { return moved.id }
            if let index = previous.firstIndex(of: old) { return current[min(index, current.count - 1)].id }
        }
        return current.first?.id
    }
}
