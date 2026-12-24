import Foundation

/// A complete snapshot of one patch, including snapshots received before execution.
/// Item identity is shared with hooks and durable Codex history.
struct ChatPatch: Equatable, Codable, Sendable {
    enum State: String, Codable, Sendable { case generating, applying, completed, failed, declined, interrupted }
    var documents: [ToolDocument]
    var state: State

    private static func contentDiff(_ content: String, adding: Bool) -> String {
        var lines = content.components(separatedBy: "\n")
        if content.isEmpty { lines = [] }
        else if content.hasSuffix("\n") { lines.removeLast() }
        let range = adding ? "-0,0 +1,\(lines.count)" : "-1,\(lines.count) +0,0"
        return "@@ \(range) @@\n" + lines.map { (adding ? "+" : "-") + $0 }.joined(separator: "\n")
    }
    static func item(id: String, changes: Any?, state: State, output: String = "") -> ChatItem? {
        var documents: [ToolDocument] = []
        if let changes = changes as? [[String: Any]] {
            for change in changes {
                guard let path = change["path"] as? String, let diff = change["diff"] as? String else { return nil }
                let kind = change["kind"] as? [String: Any]
                let type = kind?["type"] as? String
                let rendered = type == "add" || type == "delete" ? contentDiff(diff, adding: type == "add") : diff
                documents.append(ToolDocument(path: kind?["movePath"] as? String ?? path, diff: rendered))
            }
        } else if let changes = changes as? [String: [String: Any]] {
            for path in changes.keys.sorted() {
                guard let change = changes[path], let type = change["type"] as? String else { return nil }
                let diff: String
                switch type {
                case "update":
                    guard let value = change["unified_diff"] as? String else { return nil }; diff = value
                case "add", "delete":
                    guard let content = change["content"] as? String else { return nil }
                    diff = contentDiff(content, adding: type == "add")
                default: return nil
                }
                documents.append(ToolDocument(path: change["move_path"] as? String ?? path, diff: diff))
            }
        } else { return nil }
        var item = ChatItem(id: "tool-" + id, kind: .tool, text: "", title: "apply_patch", output: output,
                            completed: [.completed, .failed, .declined].contains(state),
                            exitCode: [.failed, .declined].contains(state) ? 1 : nil)
        item.patch = ChatPatch(documents: documents, state: state)
        return item
    }
}

extension ChatPatch {
    /// Collapse a literal patch-only wrapper and its adjacent execution snapshot
    /// for display. Keep both underlying records for later updates/history replay.
    static func isPatchOperation(_ item: ChatItem) -> Bool {
        item.kind == .tool && (item.patch != nil || ["Edit", "MultiEdit", "Write"].contains(item.title)
            || ["apply_patch", "patch"].contains(ToolOrchestration.normalizedName(item.title)))
    }
    static func duplicates(wrapper: ChatItem, patch: ChatItem) -> Bool {
        guard wrapper.kind == .tool, wrapper.patch == nil, isPatchOperation(patch),
              ["exec", "js", "javascript"].contains(ToolOrchestration.normalizedName(wrapper.title)),
              wrapper.text.utf8.count <= 131_072 else { return false }
        let object = ToolPresentation.json(wrapper.text) as? [String: Any]
        let code = object?["code"] as? String ?? wrapper.text
        // Only a single literal call, optionally awaited and printed. A wrapper
        // with other commands or computed arguments retains its own Tools row.
        guard let literal = singleApplyPatchLiteral(in: code),
              let input = ToolPresentation.json(literal) as? String else { return false }
        return sameEdits(request: ChatItem(id: "request", kind: .tool, text: input, title: "apply_patch"), patch: patch)
    }

    /// Linear-time parser for `^\s*(?:text\s*\(\s*)?(?:await\s+)?tools\.apply_patch\s*\(\s*"..."\s*\)\s*\)?\s*;?\s*$`.
    private static func singleApplyPatchLiteral(in code: String) -> String? {
        let chars = Array(code)
        var i = 0
        func skipWhitespace() { while i < chars.count && chars[i].isWhitespace { i += 1 } }
        func consume(_ literal: String) -> Bool {
            let target = Array(literal)
            guard i + target.count <= chars.count else { return false }
            for offset in 0..<target.count where chars[i + offset] != target[offset] { return false }
            i += target.count
            return true
        }
        skipWhitespace()
        let beforeText = i
        if consume("text") {
            skipWhitespace()
            if i < chars.count, chars[i] == "(" { i += 1; skipWhitespace() }
            else { i = beforeText }
        }
        let beforeAwait = i
        if consume("await") {
            let afterAwait = i
            skipWhitespace()
            if i == afterAwait { i = beforeAwait }
        }
        guard consume("tools.apply_patch") else { return nil }
        skipWhitespace()
        guard i < chars.count, chars[i] == "(" else { return nil }
        i += 1; skipWhitespace()
        guard i < chars.count, chars[i] == "\"" else { return nil }
        let start = i
        i += 1
        while i < chars.count {
            if chars[i] == "\\" {
                guard i + 1 < chars.count else { return nil }
                i += 2; continue
            }
            // No line terminator in a string literal (a CR LF pair is one Character, neither "\n" nor "\r").
            if chars[i].isNewline { return nil }
            if chars[i] == "\"" { break }
            i += 1
        }
        guard i < chars.count, chars[i] == "\"" else { return nil }
        i += 1
        let literal = String(chars[start..<i])
        skipWhitespace()
        guard i < chars.count, chars[i] == ")" else { return nil }
        i += 1; skipWhitespace()
        if i < chars.count, chars[i] == ")" { i += 1; skipWhitespace() }
        if i < chars.count, chars[i] == ";" { i += 1; skipWhitespace() }
        return i == chars.count ? literal : nil
    }

    static func duplicatedRequests(wrapper: ChatItem, patch: ChatItem) -> Set<String> {
        guard wrapper.kind == .tool, wrapper.patch == nil, isPatchOperation(patch),
              ["exec", "js", "javascript"].contains(ToolOrchestration.normalizedName(wrapper.title)) else { return [] }
        let object = ToolPresentation.json(wrapper.text) as? [String: Any]
        let requests = ToolOrchestration.requests(in: object?["code"] as? String ?? wrapper.text)
        // Multiple identical requests can represent distinct executions. Keep
        // those visible rather than guessing which execution this patch belongs to.
        let matches = requests.filter { isPatchOperation($0) && sameEdits(request: $0, patch: patch) }
        return matches.count == 1 ? Set(matches.map(\.id)) : []
    }

    static func sameEdits(request: ChatItem, patch: ChatItem) -> Bool {
        let requested = ToolDocument.parse(request)
        let actual = patch.patch?.documents ?? ToolDocument.parse(patch)
        guard !requested.isEmpty, requested.count == actual.count else { return false }
        func edits(_ document: ToolDocument) -> [String] {
            document.diff.components(separatedBy: "\n").filter { $0.hasPrefix("+") || $0.hasPrefix("-") }
        }
        return zip(requested.sorted { $0.path < $1.path }, actual.sorted { $0.path < $1.path }).allSatisfy {
            $0.path == $1.path && !edits($0).isEmpty && edits($0) == edits($1)
        }
    }
}

extension ChatPatch {
    /// What a wrapper call and the patch after it share: the wrapper only repeats the patch (`collapse`), or some of its
    /// requests (`hidden`).
    typealias Pairing = (collapse: Bool, hidden: Set<String>)

    static func pairing(wrapper: ChatItem, patch: ChatItem) -> Pairing {
        (duplicates(wrapper: wrapper, patch: patch), duplicatedRequests(wrapper: wrapper, patch: patch))
    }

    /// A turn's items as the transcript shows them (the Mac's tool cards and the iPhone's steps): orchestration
    /// coalesced (`ToolOrchestration.coalesced`), a wrapper that only repeats its patch folded into the patch (which
    /// keeps the wrapper's row), and the requests a wrapper repeats hidden. `pairing` may be cached by the caller.
    static func displayedItems(_ items: [ChatItem], turnID: String,
                               pairing: (_ wrapper: ChatItem, _ patch: ChatItem) -> Pairing = pairing) -> [ChatItem] {
        var result: [ChatItem] = []
        for item in ToolOrchestration.coalesced(items, turnID: turnID) {
            if let previous = result.last, !isPatchOperation(previous), isPatchOperation(item) {
                let match = pairing(previous, item)
                if match.collapse {
                    var merged = item
                    merged.rowID = previous.rowID ?? "\(turnID.utf8.count):\(turnID):\(previous.id)"
                    result[result.count - 1] = merged
                    continue
                }
                if !match.hidden.isEmpty {
                    result[result.count - 1].hiddenPatchRequests.formUnion(match.hidden)
                }
            }
            result.append(item)
        }
        return result
    }
}
