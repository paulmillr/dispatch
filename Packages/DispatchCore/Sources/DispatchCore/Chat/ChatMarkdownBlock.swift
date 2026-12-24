import Foundation

/// Markdown blocks of an agent message, line by line (the Mac's `ChatMarkdown` and the iPhone's thread draw them).
public struct ChatMarkdownBlock: Equatable, Sendable {
    /// A rendered table is a view per cell. Bound adversarial rows and columns before they can create tens of thousands of views.
    public static let tableColumnsLimit = 64
    public static let tableCellsLimit = 1_024
    public static let fenceInfoLimit = 128

    public enum Kind: Equatable, Sendable {
        case paragraph, heading(Int), list(String, Int), quote, code(String), rule, table([[String]])
    }
    public let kind: Kind
    public let text: String
    /// A table's columns as its divider row aligns them (`:--`, `:-:`, `--:`; `---` says nothing), one per column of the
    /// divider; empty for other blocks.
    public let alignments: [TableAlignment]

    /// A column's alignment, as written or as `columnAlignments` settles it.
    public enum TableAlignment: Equatable, Sendable { case unstated, leading, center, trailing }

    public init(kind: Kind, text: String, alignments: [TableAlignment] = []) {
        self.kind = kind
        self.text = text
        self.alignments = alignments
    }

    /// Line-based fences keep inline backticks and incomplete streaming fences intact.
    public static func parse(_ text: String) -> [ChatMarkdownBlock] {
        let lines = text.components(separatedBy: "\n")
        var blocks: [ChatMarkdownBlock] = []
        var paragraph: [String] = []
        var index = 0
        func flush() {
            if !paragraph.isEmpty { blocks.append(.init(kind: .paragraph, text: paragraph.joined(separator: "\n"))); paragraph = [] }
        }
        while index < lines.count {
            let line = lines[index]
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            index += 1
            if let marker = trimmed.first, marker == "`" || marker == "~", trimmed.prefix(while: { $0 == marker }).count >= 3 {
                flush()
                let length = trimmed.prefix(while: { $0 == marker }).count
                let language = TextRendering.prefix(String(trimmed.dropFirst(length)), scalars: fenceInfoLimit).text
                    .trimmingCharacters(in: .whitespaces)
                var code: [String] = []
                var closed = false
                while index < lines.count {
                    let next = lines[index].trimmingCharacters(in: .whitespaces)
                    index += 1
                    if next.prefix(while: { $0 == marker }).count >= length && next.allSatisfy({ $0 == marker }) { closed = true; break }
                    code.append(lines[index - 1])
                }
                // A streaming fence's last line is still arriving: empty, or the closing fence's first backticks, it
                // would show as a line that the next delta takes away again.
                if !closed, let last = code.last?.trimmingCharacters(in: .whitespaces), last.allSatisfy({ $0 == marker }) {
                    code.removeLast()
                }
                blocks.append(.init(kind: .code(language.isEmpty ? "text" : language), text: code.joined(separator: "\n")))
            } else if trimmed.isEmpty { flush() }
            else if trimmed.allSatisfy({ $0 == "-" }) && trimmed.count >= 3 || trimmed == "***" || trimmed == "___" {
                flush(); blocks.append(.init(kind: .rule, text: ""))
            } else if index < lines.count, line.contains("|"), isTableDivider(lines[index]) {
                flush()
                let alignments = cells(lines[index], markTruncated: false).map(alignment)
                index += 1
                var rows = [cells(line)]
                var maxColumns = rows[0].count
                var truncated = false
                while index < lines.count && lines[index].contains("|") && !lines[index].trimmingCharacters(in: .whitespaces).isEmpty {
                    let row = cells(lines[index])
                    index += 1
                    let nextColumns = max(maxColumns, row.count)
                    if (rows.count + 1) * nextColumns > tableCellsLimit {
                        truncated = true
                        continue
                    }
                    maxColumns = nextColumns
                    rows.append(row)
                }
                if truncated { rows.append(["…"]) }
                blocks.append(.init(kind: .table(rows), text: "", alignments: alignments))
            } else if trimmed.hasPrefix("#"), (1...6).contains(trimmed.prefix(while: { $0 == "#" }).count), trimmed.drop(while: { $0 == "#" }).first == " " {
                flush()
                let count = trimmed.prefix(while: { $0 == "#" }).count
                blocks.append(.init(kind: .heading(count), text: String(trimmed.dropFirst(count + 1))))
            } else if trimmed.hasPrefix("> ") || trimmed == ">" {
                flush(); blocks.append(.init(kind: .quote, text: String(trimmed.dropFirst(min(2, trimmed.count)))))
            } else if let match = trimmed.range(of: #"^(?:[-*+] |[0-9]+[.)] )"#, options: .regularExpression) {
                flush()
                let marker = String(trimmed[match]).trimmingCharacters(in: .whitespaces)
                var content = String(trimmed[match.upperBound...])
                var bullet = ["-", "*", "+"].contains(marker) ? "•" : marker
                if content.hasPrefix("[ ] ") { bullet = "☐"; content = String(content.dropFirst(4)) }
                else if content.hasPrefix("[x] ") || content.hasPrefix("[X] ") { bullet = "☑"; content = String(content.dropFirst(4)) }
                blocks.append(.init(kind: .list(bullet, min(6, (line.count - trimmed.count) / 2)), text: content))
            } else { paragraph.append(line) }
        }
        flush(); return blocks
    }
    private static func cells(_ line: String, markTruncated: Bool = true) -> [String] {
        var value = line.trimmingCharacters(in: .whitespaces)
        if value.hasPrefix("|") { value.removeFirst() }
        if value.hasSuffix("|") { value.removeLast() }
        // Escaped pipes and pipes inside inline code are content, not separators.
        var cells: [String] = [], cell = "", escaped = false, inCode = false
        for char in value {
            if escaped { cell.append(char); escaped = false; continue }
            if char == "\\" { cell.append(char); escaped = true; continue }
            if char == "`" { inCode.toggle() }
            if char == "|" && !inCode {
                cells.append(cell.trimmingCharacters(in: .whitespaces)); cell = ""
                if cells.count == tableColumnsLimit {
                    if markTruncated { cells[cells.count - 1] = "…" }
                    return cells
                }
            }
            else { cell.append(char) }
        }
        cells.append(cell.trimmingCharacters(in: .whitespaces)); return cells
    }
    /// The text a reader sees, without its Markdown: for one-line previews (the iPhone's Agents rows and Spaces lines),
    /// which showed `**bold**`, backticks and a table's pipes as typed. Headings, quotes and list items keep their
    /// words, a table's rows their cells (" · " between them, no divider), inline markup its text (links their
    /// titles); code blocks are left out unless nothing else is said.
    public static func plainText(_ text: String) -> String {
        let blocks = parse(TextRendering.rich(text).text)
        func inline(_ text: String) -> String { ChatInlineMath.plain(text) }
        let prose: [String] = blocks.compactMap { block in
            switch block.kind {
            case .paragraph, .heading, .quote, .list: inline(block.text)
            case .table(let rows): rows.map { $0.map(inline).joined(separator: " · ") }.joined(separator: "\n")
            case .code, .rule: nil
            }
        }
        let said = prose.filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        if !said.isEmpty { return said.joined(separator: "\n") }
        return blocks.compactMap { if case .code = $0.kind { $0.text } else { nil } }.joined(separator: "\n")
    }

    /// A divider cell's alignment: a colon on the left, the right or both.
    private static func alignment(_ divider: String) -> TableAlignment {
        switch (divider.hasPrefix(":"), divider.hasSuffix(":")) {
        case (true, true): .center
        case (false, true): .trailing
        case (true, false): .leading
        case (false, false): .unstated
        }
    }

    /// How a table's `columns` columns align as drawn: as the divider says when it says anything; otherwise a column of
    /// numbers (counts, sizes, durations, percentages; an empty or dash cell aside) on the right, where their places line
    /// up, the rest on the left. Agents seldom write the colons.
    public static func columnAlignments(_ rows: [[String]], declared: [TableAlignment], columns: Int) -> [TableAlignment] {
        if declared.contains(where: { $0 != .unstated }) {
            return (0..<columns).map { column in
                let stated = column < declared.count ? declared[column] : .unstated
                return stated == .unstated ? .leading : stated
            }
        }
        return (0..<columns).map { column in
            let cells = rows.dropFirst().map { column < $0.count ? $0[column] : "" }
                .map { $0.filter { !"*_`".contains($0) }.trimmingCharacters(in: .whitespaces) }
                .filter { !["", "-", "–", "—"].contains($0) }
            return !cells.isEmpty && cells.allSatisfy(isNumber) ? .trailing : .leading
        }
    }

    /// A cell that reads as a number: up to three words, each a digit run (`,` `.` `:` inside) after an optional sign or
    /// currency and before an optional short unit — `1,022`, `-3.5%`, `$12`, `41m 12s`, `1.2 GB`, `0:42`.
    public static func isNumber(_ cell: String) -> Bool {
        let words = cell.split(separator: " ")
        return (1...3).contains(words.count) && words.enumerated().allSatisfy { index, word in
            word.range(of: #"^[+\-−±~≈]?[$€£¥]?[0-9][0-9,.:]*[A-Za-zµ%]{0,3}$"#, options: .regularExpression) != nil
                || (index > 0 && word.range(of: #"^[A-Za-zµ%]{1,3}$"#, options: .regularExpression) != nil)
        }
    }

    public static func isTableDivider(_ line: String) -> Bool {
        let row = cells(line, markTruncated: false)
        return !row.isEmpty && row.allSatisfy { $0.range(of: #"^:?-{3,}:?$"#, options: .regularExpression) != nil }
    }
}

/// Bounds rich-text work and makes controls that can visually reorder or conceal source explicit. The underlying
/// file/message stays unchanged for copying and actions; this is only the string handed to text layout and Markdown.
public enum TextRendering {
    /// Under a code block or tool output shown in part: one sentence for both, as both copy all of it.
    public static let shortenedNote = "Preview shortened · Copy includes all of it"
    public static let richScalarLimit = 131_072
    public static let richLineLimit = 2_000

    public struct RichText: Equatable, Sendable {
        public let text: String
        public let truncated: Bool

        public init(text: String, truncated: Bool) {
            self.text = text
            self.truncated = truncated
        }
    }

    /// A scalar bound cannot be bypassed by one pathological extended grapheme made from thousands of scalars.
    /// The returned text is otherwise unchanged; callers that draw it must still use `visible` or a renderer that does.
    public static func prefix(_ text: String, scalars limit: Int) -> RichText {
        guard limit > 0 else { return RichText(text: "", truncated: !text.isEmpty) }
        var bounded = String.UnicodeScalarView()
        var count = 0
        for scalar in text.unicodeScalars {
            if count == limit { return RichText(text: String(bounded), truncated: true) }
            bounded.append(scalar)
            count += 1
        }
        return RichText(text: String(bounded), truncated: false)
    }

    public static func rich(_ text: String) -> RichText {
        var bounded = String.UnicodeScalarView()
        var scalars = 0, lines = 1
        var truncated = false
        for scalar in text.unicodeScalars {
            if scalars == richScalarLimit || (scalar == "\n" && lines == richLineLimit) {
                truncated = true
                break
            }
            bounded.append(scalar)
            scalars += 1
            if scalar == "\n" { lines += 1 }
        }
        return RichText(text: visible(String(bounded)), truncated: truncated)
    }

    public static func visible(_ text: String) -> String {
        let normalized = text.contains("\r\n") ? text.replacingOccurrences(of: "\r\n", with: "\n") : text
        guard normalized.unicodeScalars.contains(where: unsafe) else { return normalized }
        var result = ""
        result.reserveCapacity(normalized.utf8.count)
        let scalars = Array(normalized.unicodeScalars)
        for (index, scalar) in scalars.enumerated() {
            if scalar.value == 0x200D, index > 0, index + 1 < scalars.count,
               joinsEmoji(scalars[index - 1], scalars[index + 1]) { result.unicodeScalars.append(scalar) }
            else if let label = label(for: scalar) { result += "⟦\(label)⟧" }
            else { result.unicodeScalars.append(scalar) }
        }
        return result
    }

    /// A joiner between two emoji (👩🏽‍💻) is how the emoji is spelled, not a hidden control.
    private static func joinsEmoji(_ previous: Unicode.Scalar, _ next: Unicode.Scalar) -> Bool {
        func emoji(_ scalar: Unicode.Scalar) -> Bool { scalar.value > 0x7F && scalar.properties.isEmoji }
        return (emoji(previous) || previous.value == 0xFE0F) && emoji(next)
    }

    private static func unsafe(_ scalar: Unicode.Scalar) -> Bool {
        let value = scalar.value
        return (value < 0x20 && value != 0x09 && value != 0x0A)
            || (0x7F...0x9F).contains(value)
            || scalar.properties.generalCategory == .format
            || value == 0x2028 || value == 0x2029
    }

    private static func label(for scalar: Unicode.Scalar) -> String? {
        guard unsafe(scalar) else { return nil }
        switch scalar.value {
        case 0x00: return "NUL"
        case 0x08: return "BS"
        case 0x0D: return "CR"
        case 0x1B: return "ESC"
        case 0x061C: return "ALM"
        case 0x200B: return "ZWSP"
        case 0x200C: return "ZWNJ"
        case 0x200D: return "ZWJ"
        case 0x200E: return "LRM"
        case 0x200F: return "RLM"
        case 0x2028: return "LS"
        case 0x2029: return "PS"
        case 0x202A: return "LRE"
        case 0x202B: return "RLE"
        case 0x202C: return "PDF"
        case 0x202D: return "LRO"
        case 0x202E: return "RLO"
        case 0x2060: return "WJ"
        case 0x2066: return "LRI"
        case 0x2067: return "RLI"
        case 0x2068: return "FSI"
        case 0x2069: return "PDI"
        case 0xFEFF: return "BOM"
        default: return "U+" + String(scalar.value, radix: 16, uppercase: true)
        }
    }
}
