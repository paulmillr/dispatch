import Foundation

/// Approximate inline math in chat text: `$…$` and `\(…\)` spans drawn as Unicode (Greek letters, super- and
/// subscripts, common operators) in italic, with no TeX engine. Inline only (`$$…$$` stays as typed); a span is found
/// by pandoc's rule, so prices and shell variables stay text: the opening `$` has a non-space after it, the closing one
/// a non-space before it and no digit after it, `\$` is a dollar, and nothing inside a code span or a fenced code block
/// is math. A span not closed yet (a reply still streaming) is text until its closer comes.
///
/// Math is converted before Foundation's Markdown parse (`parse`), so `_`, `*` and `\` inside it are never Markdown:
/// each span becomes its Unicode, escaped, between two noncharacters, which the parse leaves alone and `resolve` then
/// takes out, marking the characters between them `ChatMathAttribute`. The source is never changed: Copy still takes it.
public enum ChatInlineMath {
    /// One span: its range in the text searched, delimiters included, and the TeX between them.
    public struct Span: Equatable, Sendable {
        public let range: Range<String.Index>
        public let tex: String
    }

    /// Where a math run starts and ends in `marked` text (noncharacters: never in text worth keeping).
    static let open = Unicode.Scalar(UInt32(0xFDD0))!
    static let close = Unicode.Scalar(UInt32(0xFDD1))!

    // MARK: Finding spans

    /// The math spans in `text`, in order.
    public static func spans(in text: String) -> [Span] {
        scan(text).spans
    }

    /// Where `text` opens a math span it has not closed yet (`$` by the opening rule, or `\(`), outside code; nil when
    /// every one that opened has closed. The typing reveal holds there, as at an unclosed code span.
    public static func unclosedOpening(in text: Substring) -> String.Index? {
        scan(String(text)).unclosed.map { text.index(text.startIndex, offsetBy: $0) }
    }

    /// Spans, and the character offset of the first opener with no closer after it.
    private static func scan(_ text: String) -> (spans: [Span], unclosed: Int?) {
        let characters = Array(text)
        guard characters.contains("$") || text.contains("\\(") else { return ([], nil) }
        var indices: [String.Index] = []
        indices.reserveCapacity(characters.count + 1)
        var cursor = text.startIndex
        for _ in characters { indices.append(cursor); cursor = text.index(after: cursor) }
        indices.append(text.endIndex)
        var spans: [Span] = [], unclosed: Int?
        var i = 0, lineStart = true
        var fence: (marker: Character, length: Int)?
        func whitespace(_ c: Character) -> Bool { c.isWhitespace }
        func run(_ c: Character, at start: Int) -> Int {
            var j = start
            while j < characters.count, characters[j] == c { j += 1 }
            return j - start
        }
        while i < characters.count {
            let c = characters[i]
            // A fenced code block's lines (inline text normally has none: blocks are split first) are never math.
            if lineStart {
                var j = i
                while j < characters.count, characters[j] == " " { j += 1 }
                if j < characters.count, characters[j] == "`" || characters[j] == "~" {
                    let length = run(characters[j], at: j)
                    var fenceLine = false
                    if let open = fence {
                        if characters[j] == open.marker, length >= open.length { fence = nil; fenceLine = true }
                    } else if length >= 3 {
                        fence = (characters[j], length); fenceLine = true
                    }
                    if fenceLine {
                        // The fence's own line (its info string too) is never math.
                        while i < characters.count, characters[i] != "\n" { i += 1 }
                        i += 1
                        continue
                    }
                }
            }
            if fence != nil {
                lineStart = c == "\n"
                i += 1
                continue
            }
            lineStart = c == "\n"
            switch c {
            case "`":
                // A code span: the next run of exactly as many backticks closes it; without one the run is text.
                let length = run("`", at: i)
                var j = i + length, closed: Int?
                while j < characters.count {
                    if characters[j] == "`" {
                        let other = run("`", at: j)
                        if other == length { closed = j + other; break }
                        j += other
                    } else { j += 1 }
                }
                i = closed ?? i + length
            case "\\":
                guard i + 1 < characters.count else { i += 1; continue }
                let next = characters[i + 1]
                if next == "(" {
                    // `\(…\)`: closed by the first `\)` after it.
                    var j = i + 2, closed: Int?
                    while j + 1 < characters.count {
                        if characters[j] == "\\" && characters[j + 1] == ")" { closed = j; break }
                        j += characters[j] == "\\" ? 2 : 1
                    }
                    if let closed, closed > i + 2 {
                        spans.append(Span(range: indices[i]..<indices[closed + 2], tex: String(characters[(i + 2)..<closed])))
                        i = closed + 2
                    } else {
                        if closed == nil, unclosed == nil { unclosed = i }
                        i += 2
                    }
                } else {
                    // An escaped character (`\$` among them) is text.
                    i += next.isASCII && next.isPunctuation || next.isASCII && next.isSymbol ? 2 : 1
                }
            case "$":
                // `$$` is display math, which chat does not draw: both stay text.
                if i + 1 < characters.count, characters[i + 1] == "$" { i += run("$", at: i); continue }
                guard i + 1 < characters.count, !whitespace(characters[i + 1]) else { i += 1; continue }
                var j = i + 1, closed: Int?
                while j < characters.count {
                    let d = characters[j]
                    if d == "\n" && j + 1 < characters.count && characters[j + 1] == "\n" { break }
                    if d == "\\" { j += 2; continue }
                    if d == "$" {
                        let after = j + 1 < characters.count ? characters[j + 1] : nil
                        if !whitespace(characters[j - 1]) && !(after?.isNumber == true && after?.isASCII == true) { closed = j; break }
                    }
                    j += 1
                }
                if let closed {
                    spans.append(Span(range: indices[i]..<indices[closed + 1], tex: String(characters[(i + 1)..<closed])))
                    i = closed + 1
                } else {
                    if unclosed == nil { unclosed = i }
                    i += 1
                }
            default:
                i += 1
            }
        }
        return (spans, unclosed)
    }

    // MARK: Marking and resolving

    /// `text` with each span replaced by its Unicode, escaped for Markdown, between the run's markers; any marker
    /// already in `text` is dropped first. `escaped: false` leaves the Unicode as is (text that is not parsed as Markdown).
    public static func marked(_ text: String, escaped: Bool = true) -> String {
        var text = text
        if text.unicodeScalars.contains(where: { $0 == open || $0 == close }) {
            text = String(String.UnicodeScalarView(text.unicodeScalars.filter { $0 != open && $0 != close }))
        }
        let spans = spans(in: text)
        guard !spans.isEmpty else { return text }
        var result = "", last = text.startIndex
        for span in spans {
            result += text[last..<span.range.lowerBound]
            let unicode = convert(span.tex)
            result.unicodeScalars.append(open)
            result += escaped ? escape(unicode) : unicode
            result.unicodeScalars.append(close)
            last = span.range.upperBound
        }
        result += text[last...]
        return result
    }

    /// Every ASCII punctuation mark backslash-escaped: CommonMark then reads none of them as syntax.
    static func escape(_ text: String) -> String {
        var result = ""
        for scalar in text.unicodeScalars {
            if asciiPunctuation.contains(scalar) { result.unicodeScalars.append("\\") }
            result.unicodeScalars.append(scalar)
        }
        return result
    }
    private static let asciiPunctuation = Set("!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~".unicodeScalars)

    /// `value` without the run markers, the characters between each pair marked `ChatMathAttribute`.
    public static func resolve(_ value: AttributedString) -> AttributedString {
        let scalars = value.unicodeScalars
        guard scalars.contains(where: { $0 == open || $0 == close }) else { return value }
        var result = AttributedString(), start = scalars.startIndex, inside = false
        var index = scalars.startIndex
        while index < scalars.endIndex {
            let scalar = scalars[index]
            if scalar == open || scalar == close {
                var piece = AttributedString(value[start..<index])
                if inside { piece[ChatMathAttribute.self] = true }
                result.append(piece)
                inside = scalar == open
                start = scalars.index(after: index)
            }
            index = scalars.index(after: index)
        }
        var piece = AttributedString(value[start..<scalars.endIndex])
        if inside { piece[ChatMathAttribute.self] = true }
        result.append(piece)
        return result
    }

    /// Inline Markdown as both apps parse it, with math: what `ChatMarkdownPolicy.inline` draws (before its link filter)
    /// and what the typing reveal and previews count. `text` is already visible text (`TextRendering.visible`).
    public static func parse(_ text: String) -> AttributedString {
        #if canImport(Darwin)
        if let value = try? AttributedString(markdown: marked(text),
                                             options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)) {
            return resolve(value)
        }
        #endif
        return resolve(AttributedString(marked(text, escaped: false)))
    }

    /// The characters a reader sees of inline Markdown with math (previews, speech, the reveal's count).
    public static func plain(_ text: String) -> String {
        String(parse(text).characters)
    }

    // MARK: Converting TeX

    /// `tex` drawn with Unicode: Greek letters, `^`/`_` of one character or a `{…}` group as super- or subscripts where
    /// Unicode has them all (otherwise as typed), common operators and relations, `\frac{a}{b}` as a⁄b, `\sqrt`; grouping
    /// braces go, an unknown command stays as typed.
    public static func convert(_ tex: String) -> String {
        var reader = Reader(Array(tex))
        return reader.sequence(until: nil)
    }

    private struct Reader {
        let characters: [Character]
        var i = 0
        init(_ characters: [Character]) { self.characters = characters }

        /// Converted text up to `stop` (a closing brace) or the end.
        mutating func sequence(until stop: Character?) -> String {
            var out = ""
            while i < characters.count {
                let c = characters[i]
                if let stop, c == stop { return out }
                out += element()
            }
            return out
        }

        /// One element converted: a command, a group, a script, or a character.
        mutating func element() -> String {
            let c = characters[i]
            switch c {
            case "\\": return command()
            case "{":
                i += 1
                let inner = sequence(until: "}")
                if i < characters.count { i += 1 }
                return inner
            case "^", "_":
                i += 1
                let (converted, typed) = argument()
                let map = c == "^" ? superscripts : subscripts
                if !converted.isEmpty, let scripted = Self.script(converted, map) { return scripted }
                return String(c) + typed
            default:
                i += 1
                return String(c)
            }
        }

        /// A script's or command's argument: a `{…}` group or one element. `typed`: as it reads left as typed (`{…}` kept
        /// around a group, its insides converted).
        mutating func argument() -> (converted: String, typed: String) {
            while i < characters.count, characters[i] == " " { i += 1 }
            guard i < characters.count else { return ("", "") }
            if characters[i] == "{" {
                i += 1
                let inner = sequence(until: "}")
                if i < characters.count { i += 1 }
                return (inner, "{" + inner + "}")
            }
            let one = element()
            return (one, one)
        }

        mutating func command() -> String {
            i += 1
            guard i < characters.count else { return "\\" }
            let first = characters[i]
            guard first.isLetter, first.isASCII else {
                // A one-character command: escaped braces and spacing.
                i += 1
                switch first {
                case "{", "}", "$", "%", "&", "#", "_": return String(first)
                case ",", ":", ";": return "\u{2009}"
                case "!": return ""
                case " ": return " "
                case "|": return "‖"
                default: return "\\" + String(first)
                }
            }
            var name = ""
            while i < characters.count, characters[i].isLetter, characters[i].isASCII { name.append(characters[i]); i += 1 }
            switch name {
            case "frac", "dfrac", "tfrac":
                let numerator = argument().converted, denominator = argument().converted
                return numerator + "\u{2044}" + denominator
            case "sqrt":
                let (radicand, _) = argument()
                return "√" + (radicand.count > 1 ? "(" + radicand + ")" : radicand)
            case "text", "mathrm", "mathit", "mathbf", "mathsf", "mathtt", "operatorname", "textrm", "textit", "textbf", "mbox":
                return argument().converted
            case "left", "right", "big", "Big", "bigl", "bigr", "Bigl", "Bigr", "displaystyle":
                return ""
            default:
                if let symbol = symbols[name] { return symbol }
                return "\\" + name
            }
        }

        /// `text` with every character in `map`, or nil when one has none.
        static func script(_ text: String, _ map: [Character: Character]) -> String? {
            var out = ""
            for c in text {
                guard let mapped = map[c] else { return nil }
                out.append(mapped)
            }
            return out
        }
    }

    static let symbols: [String: String] = [
        // Greek
        "alpha": "α", "beta": "β", "gamma": "γ", "delta": "δ", "epsilon": "ϵ", "varepsilon": "ε", "zeta": "ζ", "eta": "η",
        "theta": "θ", "vartheta": "ϑ", "iota": "ι", "kappa": "κ", "lambda": "λ", "mu": "μ", "nu": "ν", "xi": "ξ",
        "omicron": "ο", "pi": "π", "varpi": "ϖ", "rho": "ρ", "varrho": "ϱ", "sigma": "σ", "varsigma": "ς", "tau": "τ",
        "upsilon": "υ", "phi": "ϕ", "varphi": "φ", "chi": "χ", "psi": "ψ", "omega": "ω",
        "Gamma": "Γ", "Delta": "Δ", "Theta": "Θ", "Lambda": "Λ", "Xi": "Ξ", "Pi": "Π", "Sigma": "Σ", "Upsilon": "Υ",
        "Phi": "Φ", "Psi": "Ψ", "Omega": "Ω",
        // Relations and operators
        "le": "≤", "leq": "≤", "ge": "≥", "geq": "≥", "ne": "≠", "neq": "≠", "approx": "≈", "sim": "∼", "simeq": "≃",
        "equiv": "≡", "propto": "∝", "ll": "≪", "gg": "≫",
        "to": "→", "rightarrow": "→", "leftarrow": "←", "gets": "←", "leftrightarrow": "↔", "Rightarrow": "⇒",
        "Leftarrow": "⇐", "Leftrightarrow": "⇔", "implies": "⇒", "iff": "⇔", "mapsto": "↦",
        "infty": "∞", "sum": "∑", "prod": "∏", "int": "∫", "oint": "∮", "partial": "∂", "nabla": "∇",
        "cdot": "⋅", "times": "×", "div": "÷", "pm": "±", "mp": "∓", "circ": "∘", "ast": "∗", "star": "⋆",
        "in": "∈", "notin": "∉", "ni": "∋", "subset": "⊂", "subseteq": "⊆", "supset": "⊃", "supseteq": "⊇",
        "cup": "∪", "cap": "∩", "setminus": "∖", "emptyset": "∅", "varnothing": "∅",
        "forall": "∀", "exists": "∃", "neg": "¬", "lnot": "¬", "land": "∧", "wedge": "∧", "lor": "∨", "vee": "∨",
        "ldots": "…", "dots": "…", "cdots": "⋯", "vdots": "⋮", "ddots": "⋱",
        "prime": "′", "degree": "°", "angle": "∠", "perp": "⊥", "parallel": "∥", "mid": "∣",
        "langle": "⟨", "rangle": "⟩", "lfloor": "⌊", "rfloor": "⌋", "lceil": "⌈", "rceil": "⌉",
        "hbar": "ℏ", "ell": "ℓ", "Re": "ℜ", "Im": "ℑ", "aleph": "ℵ",
        "quad": "\u{2003}", "qquad": "\u{2003}\u{2003}",
        "log": "log", "ln": "ln", "exp": "exp", "sin": "sin", "cos": "cos", "tan": "tan", "lim": "lim",
        "max": "max", "min": "min", "det": "det", "gcd": "gcd",
    ]

    static let superscripts: [Character: Character] = {
        var map: [Character: Character] = ["+": "⁺", "-": "⁻", "−": "⁻", "=": "⁼", "(": "⁽", ")": "⁾", "∘": "°", "′": "′"]
        for (digit, mark) in zip("0123456789", "⁰¹²³⁴⁵⁶⁷⁸⁹") { map[digit] = mark }
        for (letter, mark) in zip("abcdefghijklmnoprstuvwxyz", "ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻ") { map[letter] = mark }
        for (letter, mark) in zip("ABDEGHIJKLMNOPRTUVW", "ᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂ") { map[letter] = mark }
        return map
    }()

    static let subscripts: [Character: Character] = {
        var map: [Character: Character] = ["+": "₊", "-": "₋", "−": "₋", "=": "₌", "(": "₍", ")": "₎"]
        for (digit, mark) in zip("0123456789", "₀₁₂₃₄₅₆₇₈₉") { map[digit] = mark }
        for (letter, mark) in zip("aehijklmnoprstuvx", "ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓ") { map[letter] = mark }
        return map
    }()
}

/// Characters drawn from a math span (`ChatInlineMath`): both apps draw them in italic, as they draw inline code in
/// its font.
public enum ChatMathAttribute: AttributedStringKey {
    public typealias Value = Bool
    public static let name = "DispatchChatMath"
}
