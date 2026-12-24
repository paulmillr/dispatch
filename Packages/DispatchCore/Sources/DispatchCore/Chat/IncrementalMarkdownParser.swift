import Foundation

/// Incremental, prefix-sealing parser over `ChatMarkdownBlock` for streaming assistant replies.
///
/// As a streaming reply grows, completed blocks before the active tail (closed code fences,
/// separated paragraphs, completed tables, headings/lists/quotes/rules that cannot retroactively
/// become a table header) are sealed once and reused in O(tail) time instead of re-parsing the
/// entire message on every delta. Output is guaranteed identical to
/// `ChatMarkdownBlock.parse(TextRendering.rich(text).text)`.
public struct IncrementalMarkdownDocument: Equatable, Sendable {
    public let blocks: [ChatMarkdownBlock]
    /// Number of leading blocks in `blocks` that are permanently sealed and will not change if more text is appended.
    public let sealedCount: Int
    /// Whether `TextRendering.rich` truncated the source text for safety bounds.
    public let truncated: Bool

    // Internal seal state for fast incremental continuation when new text extends this document.
    let sealedRawPrefix: String
    let sealedScalarCount: Int
    let sealedLineCount: Int

    public init(
        blocks: [ChatMarkdownBlock],
        sealedCount: Int,
        truncated: Bool,
        sealedRawPrefix: String = "",
        sealedScalarCount: Int = 0,
        sealedLineCount: Int = 0
    ) {
        self.blocks = blocks
        self.sealedCount = sealedCount
        self.truncated = truncated
        self.sealedRawPrefix = sealedRawPrefix
        self.sealedScalarCount = sealedScalarCount
        self.sealedLineCount = sealedLineCount
    }

    /// Parses `text` incrementally when `text` extends `previous`'s sealed raw prefix; otherwise performs a full parse.
    public static func parse(_ text: String, previous: IncrementalMarkdownDocument? = nil) -> IncrementalMarkdownDocument {
        if let previous,
           previous.sealedCount > 0,
           !previous.truncated,
           !previous.sealedRawPrefix.isEmpty,
           previous.sealedScalarCount < TextRendering.richScalarLimit,
           previous.sealedLineCount < TextRendering.richLineLimit,
           text.utf8.count >= previous.sealedRawPrefix.utf8.count,
           // Bytes, not `hasPrefix`: canonically equivalent text (NFC against NFD) has another length, and the tail
           // is cut at the prefix's byte count.
           text.utf8.starts(with: previous.sealedRawPrefix.utf8) {
            let tailStart = text.utf8.index(text.utf8.startIndex, offsetBy: previous.sealedRawPrefix.utf8.count)
            let rawTail = String(text[tailStart...])
            let renderedTail = richBounded(
                rawTail,
                startingScalars: previous.sealedScalarCount,
                startingLines: previous.sealedLineCount
            )
            let tailParsed = parseLinesWithSeal(
                rawText: rawTail,
                renderedText: renderedTail.text,
                truncated: renderedTail.truncated,
                startingScalars: previous.sealedScalarCount,
                startingLines: previous.sealedLineCount
            )
            let sealedPrefixBlocks = Array(previous.blocks.prefix(previous.sealedCount))
            let combinedBlocks = sealedPrefixBlocks + tailParsed.blocks
            let combinedSealedCount = previous.sealedCount + tailParsed.sealedCount
            let combinedRawPrefix = tailParsed.sealedRawPrefix.isEmpty
                ? previous.sealedRawPrefix
                : previous.sealedRawPrefix + tailParsed.sealedRawPrefix
            let combinedScalars = tailParsed.sealedRawPrefix.isEmpty
                ? previous.sealedScalarCount
                : tailParsed.sealedScalarCount
            let combinedLines = tailParsed.sealedRawPrefix.isEmpty
                ? previous.sealedLineCount
                : tailParsed.sealedLineCount
            return IncrementalMarkdownDocument(
                blocks: combinedBlocks,
                sealedCount: combinedSealedCount,
                truncated: renderedTail.truncated,
                sealedRawPrefix: combinedRawPrefix,
                sealedScalarCount: combinedScalars,
                sealedLineCount: combinedLines
            )
        }

        let rendered = TextRendering.rich(text)
        return parseLinesWithSeal(
            rawText: text,
            renderedText: rendered.text,
            truncated: rendered.truncated,
            startingScalars: 0,
            startingLines: 1
        )
    }

    /// Applies the exact `TextRendering.rich` scalar/line limits starting from an already-accounted prefix budget.
    /// Because `sealedRawPrefix` always ends with `"\n"`, neither `\r\n` normalization nor emoji ZWJ joining can cross the boundary.
    private static func richBounded(
        _ rawTail: String,
        startingScalars: Int,
        startingLines: Int
    ) -> TextRendering.RichText {
        var bounded = String.UnicodeScalarView()
        var scalars = startingScalars
        var lines = startingLines
        var truncated = false
        for scalar in rawTail.unicodeScalars {
            if scalars == TextRendering.richScalarLimit || (scalar == "\n" && lines == TextRendering.richLineLimit) {
                truncated = true
                break
            }
            bounded.append(scalar)
            scalars += 1
            if scalar == "\n" { lines += 1 }
        }
        return TextRendering.RichText(text: TextRendering.visible(String(bounded)), truncated: truncated)
    }

    /// Parses `renderedText` using the exact same rules as `ChatMarkdownBlock.parse`, while computing the
    /// furthest line index `sealLine` whose preceding blocks are mathematically immutable under any append.
    private static func parseLinesWithSeal(
        rawText: String,
        renderedText: String,
        truncated: Bool,
        startingScalars: Int,
        startingLines: Int
    ) -> IncrementalMarkdownDocument {
        let blocks = ChatMarkdownBlock.parse(renderedText)
        guard !truncated else {
            return IncrementalMarkdownDocument(blocks: blocks, sealedCount: 0, truncated: true)
        }

        let lines = renderedText.components(separatedBy: "\n")
        // We need at least one newline so at least one line is immutable (not the trailing line being appended to).
        guard lines.count >= 2 else {
            return IncrementalMarkdownDocument(blocks: blocks, sealedCount: 0, truncated: false)
        }

        var blockCount = 0
        var hasParagraph = false
        var index = 0
        var lastSealedBlockCount = 0
        var lastSealedLineIndex = 0 // index of first unsealed line (0-based into `lines`)

        func flushParagraph() {
            if hasParagraph {
                blockCount += 1
                hasParagraph = false
            }
        }

        let lastLine = lines.count - 1

        while index < lines.count {
            let lineIndex = index
            let line = lines[index]
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            index += 1

            if let marker = trimmed.first, marker == "`" || marker == "~",
               trimmed.prefix(while: { $0 == marker }).count >= 3 {
                flushParagraph()
                let length = trimmed.prefix(while: { $0 == marker }).count
                var closed = false
                var closeLineIndex = lineIndex
                while index < lines.count {
                    let next = lines[index].trimmingCharacters(in: .whitespaces)
                    closeLineIndex = index
                    index += 1
                    if next.prefix(while: { $0 == marker }).count >= length && next.allSatisfy({ $0 == marker }) {
                        closed = true
                        break
                    }
                }
                blockCount += 1
                // A closed fence whose closing line is followed by a newline is permanently sealed.
                if closed, closeLineIndex < lastLine {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if trimmed.isEmpty {
                flushParagraph()
                // A blank line followed by a newline permanently seals everything before it.
                if lineIndex < lastLine {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if (trimmed.allSatisfy({ $0 == "-" }) && trimmed.count >= 3) || trimmed == "***" || trimmed == "___" {
                flushParagraph()
                blockCount += 1
                if lineIndex < lastLine {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if index < lines.count, line.contains("|"), ChatMarkdownBlock.isTableDivider(lines[index]) {
                flushParagraph()
                index += 1 // consume divider line
                while index < lines.count,
                      lines[index].contains("|"),
                      !lines[index].trimmingCharacters(in: .whitespaces).isEmpty {
                    index += 1
                }
                blockCount += 1
                // Table only seals if a non-table line terminated it AND that terminating line is already complete (< lastLine).
                // Note: `index` points to the terminating line (not yet consumed), so if `index < lastLine`,
                // everything strictly before `index` (the entire table) is permanently sealed.
                if index < lastLine {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if trimmed.hasPrefix("#"),
                      (1...6).contains(trimmed.prefix(while: { $0 == "#" }).count),
                      trimmed.drop(while: { $0 == "#" }).first == " " {
                flushParagraph()
                blockCount += 1
                // A line containing `|` could retroactively become a table header if the immediately following line
                // is still streaming and turns into a table divider; wait until the next line is complete too.
                if lineIndex < lastLine && (!line.contains("|") || index < lastLine) {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if trimmed.hasPrefix("> ") || trimmed == ">" {
                flushParagraph()
                blockCount += 1
                if lineIndex < lastLine && (!line.contains("|") || index < lastLine) {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else if trimmed.range(of: #"^(?:[-*+] |[0-9]+[.)] )"#, options: .regularExpression) != nil {
                flushParagraph()
                blockCount += 1
                if lineIndex < lastLine && (!line.contains("|") || index < lastLine) {
                    lastSealedBlockCount = blockCount
                    lastSealedLineIndex = index
                }
            } else {
                hasParagraph = true
            }
        }
        flushParagraph()

        guard lastSealedBlockCount > 0, lastSealedLineIndex > 0 else {
            return IncrementalMarkdownDocument(blocks: blocks, sealedCount: 0, truncated: false)
        }

        // Map `lastSealedLineIndex` (number of complete `\n`-terminated lines in `renderedText`) back to `rawText`.
        // Because `TextRendering.visible` never inserts or removes `\n` (it only maps `\r\n` -> `\n` and escapes
        // non-LF controls), the `lastSealedLineIndex`-th `\n` in `rawText` corresponds 1:1 with `renderedText`!
        guard let cut = rawPrefixAfter(newlines: lastSealedLineIndex, in: rawText, startingScalars: startingScalars, startingLines: startingLines) else {
            return IncrementalMarkdownDocument(blocks: blocks, sealedCount: 0, truncated: false)
        }

        return IncrementalMarkdownDocument(
            blocks: blocks,
            sealedCount: lastSealedBlockCount,
            truncated: false,
            sealedRawPrefix: cut.prefix,
            sealedScalarCount: cut.scalars,
            sealedLineCount: cut.lines
        )
    }

    private static func rawPrefixAfter(
        newlines target: Int,
        in rawText: String,
        startingScalars: Int,
        startingLines: Int
    ) -> (prefix: String, scalars: Int, lines: Int)? {
        guard target > 0 else { return nil }
        var seen = 0
        var scalars = startingScalars
        var lines = startingLines
        var cursor = rawText.unicodeScalars.startIndex
        let end = rawText.unicodeScalars.endIndex
        while cursor < end {
            let scalar = rawText.unicodeScalars[cursor]
            scalars += 1
            rawText.unicodeScalars.formIndex(after: &cursor)
            if scalar == "\n" {
                lines += 1
                seen += 1
                if seen == target {
                    return (String(rawText.unicodeScalars[..<cursor]), scalars, lines)
                }
            }
        }
        return nil
    }
}
