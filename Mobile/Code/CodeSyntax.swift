import DispatchCore
import SwiftUI
import UIKit

/// The desktop syntax palette on the phone (M5d, M5e): keywords pink, calls blue, strings green, types purple, numbers
/// and constants amber, comments grey, the rest light grey. The shared scanner's mobile profile keeps the mockup's
/// finer roles (types and constants apart from keywords) and keyword sets per language.
enum CodeSyntax {
    enum Role: String, CaseIterable, Sendable {
        case plain, keyword, call, string, type, number, comment

        var uiColor: UIColor {
            switch self {
            case .plain: CodePalette.ink
            case .keyword: CodePalette.keyword
            case .call: CodePalette.call
            case .string: CodePalette.string
            case .type: CodePalette.type
            case .number: CodePalette.number
            case .comment: CodePalette.comment
            }
        }
        var color: Color { Self.colors[self]! }
        private static let colors: [Role: Color] = Dictionary(uniqueKeysWithValues: allCases.map { ($0, Color(uiColor: $0.uiColor)) }) // unique-keys: an enum's cases
    }

    /// The colour of each role: the app's (`standard`), or a scheme's (`ChatPalette`); `id` keys caches of coloured text.
    struct Colors: Equatable {
        let id: String
        let colors: [Role: Color]
        subscript(role: Role) -> Color { colors[role] ?? role.color }
        static let standard = Colors(id: "app", colors: [:])
        static func == (a: Self, b: Self) -> Bool { a.id == b.id }
    }

    struct Token: Equatable, Sendable {
        let range: NSRange
        let role: Role
    }

    /// Larger code is shown plain, as on the Mac.
    static let limit = SyntaxScanner.limit

    /// The language for a fence tag or a path ("ts", "src/lib/idempotent.ts", "Swift"), as the Mac names them.
    static func language(_ hint: String) -> String {
        SyntaxScanner.language(hint, profile: .mobile)
    }

    /// The tokens of `code`, in order and never overlapping; text between them is `.plain`.
    static func tokens(_ code: String, language hint: String) -> [Token] {
        SyntaxScanner.tokens(code, language: hint, profile: .mobile).map { token in
            // The mobile profile emits only code roles; diff and Markdown keep their dedicated renderers.
            Token(range: token.range, role: Role(rawValue: token.role.rawValue)!)
        }
    }

    /// `code` as attributed text in the palette (no font).
    static func attributed(_ code: String, language: String) -> NSAttributedString {
        let code = TextRendering.visible(code)
        let result = NSMutableAttributedString(string: code, attributes: [.foregroundColor: CodePalette.ink])
        for token in tokens(code, language: language) {
            result.addAttribute(.foregroundColor, value: token.role.uiColor, range: token.range)
        }
        return result
    }

    /// `code` cut into lines, each as attributed text in the palette (SwiftUI colours): one pass over the whole text, so
    /// a string or comment that spans lines keeps its colour on every line.
    static func lines(_ code: String, language: String, colors: Colors = .standard) -> [AttributedString] {
        let code = TextRendering.visible(code)
        let utf16 = code.utf16
        var lines: [AttributedString] = []
        var line = AttributedString()
        var position = 0, index = code.startIndex
        func append(to end: String.Index, offset: Int, color: Color) {
            let parts = code[index..<end].split(separator: "\n", omittingEmptySubsequences: false)
            for (number, part) in parts.enumerated() {
                if number > 0 {
                    lines.append(line)
                    line = AttributedString()
                }
                guard !part.isEmpty else { continue }
                var piece = AttributedString(String(part))
                piece.foregroundColor = color
                line.append(piece)
            }
            position = offset
            index = end
        }
        for token in tokens(code, language: language) {
            let lower = token.range.location, upper = NSMaxRange(token.range)
            guard lower >= position, upper > lower, upper <= utf16.count else { continue }
            let start = utf16.index(index, offsetBy: lower - position)
            let end = utf16.index(start, offsetBy: upper - lower)
            guard start.samePosition(in: code.unicodeScalars) != nil, end.samePosition(in: code.unicodeScalars) != nil
            else { continue }
            append(to: start, offset: lower, color: colors[.plain])
            append(to: end, offset: upper, color: colors[token.role])
        }
        append(to: code.endIndex, offset: utf16.count, color: colors[.plain])
        lines.append(line)
        return lines
    }
}

/// The mockup's code colours (M5d, M5e), shared by the diff viewer and the composer: the dark palette in dark, a
/// deeper one with the same roles in light (asset catalog, `Code…` colours). Dynamic: TextKit and SwiftUI resolve them
/// per trait collection when they draw.
enum CodePalette {
    static let ink = UIColor.dispatch("CodeInk")
    static let keyword = UIColor.dispatch("CodeKeyword")
    static let call = UIColor.dispatch("CodeCall")
    static let string = UIColor.dispatch("CodeString")
    static let type = UIColor.dispatch("CodeType")
    static let number = UIColor.dispatch("CodeNumber")
    static let comment = UIColor.dispatch("CodeComment")
    /// Diff rows and counts, in colorblind mode that vision's (`UIColor.change`).
    static let added = UIColor.change("Added", added: true)
    static let removed = UIColor.change("Destructive", added: false)
    static let addedRow = added.dynamic(alpha: 0.12)
    static let removedRow = removed.dynamic(alpha: 0.12)
    static let hunk = call
    static let hunkRow = call.dynamic(alpha: 0.08)
    /// Line numbers, disclosure triangles and fence tags: the tertiary label.
    static let gutter = UIColor.tertiaryLabel
    static let hairline = UIColor.dispatch("Hairline")
    /// The composer's fenced panel and inline chip.
    static let panel = UIColor.dispatch("CodePanel")
    static let panelBorder = UIColor.dispatch("CodePanelBorder")
    static let panelRule = UIColor.dispatch("CodePanelRule")
    static let chip = UIColor.dispatch("CodeChip")
}
