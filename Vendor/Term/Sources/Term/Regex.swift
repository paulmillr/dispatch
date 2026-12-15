// A backtracking matcher for a specified, differentially tested subset of Oniguruma (UTF-8,
// ONIG_OPTION_NONE): literals, `.` (any scalar except `\n`), `^`/`$` line anchors, `\b`/`\B` word
// boundaries (outside lookbehind), `\w \W \d \D \s \S`, `\n \t \r` and escaped ASCII punctuation,
// non-empty character classes `[...]` / `[^...]` with ranges (no nested `[` or `&&` intersection),
// groups `(...)` / `(?:...)` (no capturing groups inside negative lookbehind), alternation `|`,
// single greedy/lazy quantifiers `* + ? {m,} {m,n}` and fixed `{m}` (bounds <= 100,000; no `{m}?`,
// no bare assertion targets, and no `m >= 2` on a body that can match empty), and lookahead /
// lookbehind (no lookaround nested inside lookbehind). Patterns outside this subset are refused
// loudly at compile time. Leftmost match, first alternative first, empty-loop exit matching
// Oniguruma's OP_EMPTY_CHECK_END; matching uses an explicit stack and a shared 100,000-step budget
// without ever returning a spurious match. `\w` and `\d` are Oniguruma 6.9.9's (Unicode 15.1), the
// version Ghostty pins, on every code point.

public struct Regex {
    static let searchRetryLimit = 100_000
    /// Not from a constant alone: a host's link patterns can come from configuration or from a program, so a pattern
    /// this matcher could not run safely does not compile. A repeat count past oniguruma's (ONIG_MAX_REPEAT_NUM), a
    /// range written high to low (in a class, or {m,n}), groups nested deeper than this, or any construct outside the
    /// tested Oniguruma subset.
    static let maxRepeat = 100_000
    static let maxGroupDepth = 256

    enum Anchor { case lineStart, lineEnd, wordBoundary, nonWordBoundary }

    enum Scalar {
        case char(UInt32)
        case any
        case word(negated: Bool) // a bare \w or \W is a ctype, unlike [\w]
        case set([Item], negated: Bool)

        func matches(_ c: UInt32) -> Bool {
            switch self {
            case .char(let literal): return c == literal
            case .any: return c != 0x0A
            case .word(let negated): return Unicode.isWord(c) != negated
            case .set(let items, let negated): return Matcher.contains(items, c) != negated
            }
        }

        // is_exclusive checks class overlap only when at least one side
        // is wholly single-byte, plus the complementary word types.
        func disjoint(with other: Scalar) -> Bool {
            if case .word(let a) = self, case .word(let b) = other { return a != b }
            func asciiOnly(_ value: Scalar) -> Bool {
                guard case .set(let items, false) = value else { return false }
                return items.allSatisfy {
                    switch $0 {
                    case .char(let c), .range(_, let c): return c < 128
                    default: return false
                    }
                }
            }
            guard asciiOnly(self) || asciiOnly(other) else { return false }
            return !(UInt32(0)..<128).contains { matches($0) && other.matches($0) }
        }
    }

    indirect enum Node {
        case scalar(Scalar)
        case literal([UInt32])  // one string token in a lookbehind
        case anchor(Anchor)
        case seq([Node])
        case alt([Node])
        case loop(Node, min: Int, max: Int?, greedy: Bool)
        case capture(Node)
        case look(Node, behind: Width?, negated: Bool)

        /// Matches Oniguruma's `NODE_IS_INVALID_QUANTIFIER_TARGET`: bare anchors, lookarounds, and
        /// alternations containing a bare anchor or lookaround branch cannot be quantified.
        var isRepeatable: Bool {
            switch self {
            case .anchor, .look: false
            case .capture(let body): body.isRepeatable
            case .alt(let branches): branches.allSatisfy(\.isRepeatable)
            default: true
            }
        }

        /// Sound static nullability check: true whenever this node can match zero scalars.
        /// Used to reject `min >= 2` repetitions of nullable bodies, where Oniguruma's own
        /// semantics depend on its internal bytecode-expansion threshold (unrolling vs OP_REPEAT).
        var canMatchEmpty: Bool {
            switch self {
            case .scalar, .literal: false
            case .anchor, .look: true
            case .capture(let body): body.canMatchEmpty
            case .seq(let nodes): nodes.allSatisfy(\.canMatchEmpty)
            case .alt(let nodes): nodes.contains(where: \.canMatchEmpty)
            case .loop(let body, let min, _, _): min == 0 || body.canMatchEmpty
            }
        }

        /// A leading repeat of a character, class or literal string in a lookbehind
        /// can stop at its minimum. A capture or a choice prevents the reduction.
        var reduciblePrefix: Bool {
            switch self {
            case .scalar, .literal: return true
            default: return false
            }
        }

        var literalScalars: [UInt32]? {
            switch self {
            case .scalar(.char(let c)): return [c]
            case .literal(let text): return text
            default: return nil
            }
        }

        // Oniguruma's tune_quantifier_body may turn a small fixed string
        // repeat into a string before a surrounding repeat is classified.
        func fixedString(_ count: Int) -> Node? {
            guard count > 1, count <= 100, let text = literalScalars, text.count <= 100 / count else { return nil }
            let bytes = text.reduce(0) { $0 + UnicodeScalar($1)!.utf8.count }
            guard bytes <= 100 / count else { return nil }
            return .literal(Array(repeating: text, count: count).flatMap { $0 })
        }

        private enum SimpleRepeat {
            case optional, star, plus, lazyOptional, lazyStar, lazyPlus

            init?(_ lo: Int, _ hi: Int?, _ greedy: Bool) {
                switch (lo, hi) {
                case (0, 1): self = greedy ? .optional : .lazyOptional
                case (0, nil): self = greedy ? .star : .lazyStar
                case (1, nil): self = greedy ? .plus : .lazyPlus
                default: return nil
                }
            }
        }

        // Oniguruma reduces adjacent quantifiers before measuring a lookbehind.
        // For example, (?:a?)* becomes a*, so the leading repeat can be dropped.
        // A capture between the two repeats prevents this reduction.
        func repeatedInLookbehind(_ lo: Int, _ hi: Int?, _ greedy: Bool) -> Node {
            if lo == 1 && hi == 1 { return self }
            if hi == lo, let string = fixedString(lo) { return string }
            let nested = Node.loop(self, min: lo, max: hi, greedy: greedy)
            guard case .loop(let body, let lower, let upper, let innerGreedy) = self,
                  let inner = SimpleRepeat(lower, upper, innerGreedy),
                  let outer = SimpleRepeat(lo, hi, greedy) else { return nested }

            switch (inner, outer) {
            case (.optional, .lazyPlus), (.plus, .lazyOptional), (.lazyPlus, .optional):
                return nested
            case (.star, .lazyOptional), (.star, .lazyStar), (.plus, .lazyStar):
                return .loop(.loop(body, min: 1, max: nil, greedy: true), min: 0, max: 1, greedy: false)
            case (.optional, .lazyOptional):
                return .loop(body, min: 0, max: 1, greedy: false)
            case (.optional, .star), (.optional, .plus), (.plus, .optional), (.plus, .star), (.lazyPlus, .star):
                return .loop(body, min: 0, max: nil, greedy: true)
            case (.lazyPlus, .plus):
                return .loop(body, min: 1, max: nil, greedy: true)
            case (.optional, .lazyStar), (.lazyOptional, .star), (.lazyOptional, .plus),
                 (.lazyOptional, .lazyStar), (.lazyOptional, .lazyPlus), (.lazyPlus, .lazyOptional), (.lazyPlus, .lazyStar):
                return .loop(body, min: 0, max: nil, greedy: false)
            case (.optional, .optional), (.star, _), (.plus, .plus), (.plus, .lazyPlus),
                 (.lazyOptional, .optional), (.lazyOptional, .lazyOptional), (.lazyStar, _), (.lazyPlus, .lazyPlus):
                return self
            }
        }

        private var requiredHead: Node? {
            switch self {
            case .scalar(.any): return nil
            case .scalar, .literal: return self
            case .seq(let parts): return parts.first?.requiredHead
            case .loop(let body, let lo, _, _) where lo > 0: return body.requiredHead
            case .capture(let body): return body.requiredHead
            default: return nil
            }
        }

        // tune_next wraps a disjoint greedy * or + in an atomic group.
        // That group is no longer a bare repeat eligible for prefix reduction.
        func disjointHead(from next: Node) -> Bool {
            guard let x = requiredHead, let y = next.requiredHead else { return false }
            if let a = x.literalScalars, let b = y.literalScalars {
                return zip(a, b).contains { $0 != $1 }
            }
            if let a = x.literalScalars, case .scalar(let b) = y { return !b.matches(a[0]) }
            if let b = y.literalScalars, case .scalar(let a) = x { return !a.matches(b[0]) }
            guard case .scalar(let a) = x, case .scalar(let b) = y else { return false }
            return a.disjoint(with: b)
        }
    }

    /// An unbounded lookbehind can include fixed arms longer than the validation
    /// limit. Preserve their exact search distances up to the largest possible input.
    struct Width {
        static let limit = 65_535
        var min: Int
        var max: Int?
        // Oniguruma's min_is_sure. A zero-width anchor or a capture
        // prevents folding a lookbehind to an unconditional empty match.
        var minimumIsSure = true

        var allowed: Bool { min <= Self.limit && (max ?? 0) <= Self.limit }

        static func validLookbehind(_ node: Node) -> Bool {
            let width = of(node, prefix: .validate)
            guard width.allowed else { return false }
            // Oniguruma 6.9.9, node_char_len1 and tune_look_behind: when all
            // alternatives after the first are fixed, the top-level branches
            // are checked separately. A short arm can otherwise hide an
            // excessive minimum behind an unbounded maximum. An unconditional
            // empty match short-circuits that split.
            if width.max == nil, !(width.min == 0 && width.minimumIsSure), case .alt(let arms) = node {
                let split = arms.dropFirst().allSatisfy { arm in
                    let w = leadingArm(arm)
                    return w.min == w.max
                }
                // After a split each arm is a lookbehind of its own. A nested
                // choice can itself split and expose an oversized branch.
                if split { return arms.allSatisfy(validLookbehind) }
            }
            return true
        }

        // A longer leading bare repeat has the same minimum-length suffix.
        // Search can shorten it even when validation sees an atomic group.
        // Keep the common shortest-first loop for overlapping or variable
        // widths. Exhausting a variable arm first can starve a short one.
        static func assertion(_ node: Node, negated: Bool) -> Node {
            let width = of(node, prefix: .search)
            let ordinary = Node.look(node, behind: width, negated: negated)
            guard case .alt = node, let end = width.max, end - width.min > 1 else { return ordinary }

            var groups: [Int: [Node]] = [:]
            func collect(_ arm: Node) -> Bool {
                if case .alt(let nested) = arm { return nested.allSatisfy(collect) }
                let w = of(arm, prefix: .search)
                guard w.min == w.max else { return false }
                groups[w.min, default: []].append(arm)
                return true
            }
            guard collect(node), groups.count <= end - width.min else { return ordinary }
            // No backreferences. Check only reachable distances, nearest
            // first, and apply the sign to the union once.
            let checks = groups.keys.sorted().map { length -> Node in
                let arms = groups[length]!
                let body = arms.count == 1 ? arms[0] : Node.alt(arms)
                return .look(body, behind: Width(min: length, max: length), negated: false)
            }
            return .look(.alt(checks), behind: nil, negated: negated)
        }

        // alt_reduce_in_look_behind visits just the outer choice. Its arms
        // may start with a repeat, but it never descends into another choice.
        private static func leadingArm(_ node: Node) -> Width {
            if case .alt = node { return of(node) }
            return of(node, prefix: .validate)
        }

        private static func times(_ length: Int, _ count: Int) -> Int {
            let (value, overflow) = length.multipliedReportingOverflow(by: count)
            return overflow ? Int.max : value
        }

        private static func plus(_ a: Int, _ b: Int) -> Int {
            let (value, overflow) = a.addingReportingOverflow(b)
            return overflow ? Int.max : value
        }

        enum Prefix { case none, validate, search }

        static func of(_ node: Node, prefix: Prefix = .none) -> Width {
            switch node {
            case .scalar: return Width(min: 1, max: 1)
            case .literal(let text): return Width(min: text.count, max: text.count)
            case .anchor, .look: return Width(min: 0, max: 0, minimumIsSure: false)
            case .capture(let body):
                let w = of(body)
                return Width(min: w.min, max: w.max, minimumIsSure: false)
            case .seq(let nodes):
                var sum = Width(min: 0, max: 0)
                var leading = prefix != .none
                for (index, part) in nodes.enumerated() {
                    let w: Width
                    if leading, case .loop(let body, let lo, let hi, let greedy) = part, body.reduciblePrefix {
                        let atomic = prefix == .validate && greedy && hi == nil && lo <= 1 && index + 1 < nodes.count
                            && body.disjointHead(from: nodes[index + 1])
                        w = of(part, prefix: atomic ? .none : prefix)
                        leading = !atomic && lo == 0
                    } else {
                        w = of(part)
                        leading = false
                    }
                    sum.min = plus(sum.min, w.min)
                    sum.minimumIsSure = sum.minimumIsSure && w.minimumIsSure
                    if let a = sum.max, let b = w.max {
                        sum.max = plus(a, b)
                    } else {
                        sum.max = nil
                    }
                }
                return sum
            case .alt(let branches):
                var result = Width(min: Int.max, max: 0, minimumIsSure: false)
                for part in branches {
                    let w = prefix == .validate ? leadingArm(part) : of(part, prefix: prefix)
                    if w.min < result.min {
                        result.min = w.min
                        result.minimumIsSure = w.minimumIsSure
                    } else if w.min == result.min && w.minimumIsSure {
                        result.minimumIsSure = true
                    }
                    if let a = result.max, let b = w.max { result.max = Swift.max(a, b) }
                    else { result.max = nil }
                }
                return result
            case .loop(let body, let lo, let hi, _):
                let w = of(body)
                let lower = times(w.min, lo)
                if hi == 0 { return Width(min: 0, max: 0) }
                if prefix != .none && body.reduciblePrefix { return Width(min: lower, max: lower) }
                let upper = hi.flatMap { count in w.max.map { times($0, count) } }
                return Width(min: lower, max: w.max == 0 ? 0 : upper, minimumIsSure: w.minimumIsSure)
            }
        }
    }

    enum Item {
        case char(UInt32), range(UInt32, UInt32)
        case word, nonWord, digit, nonDigit, space, nonSpace
    }

    private let program: [Op]

    /// nil: syntax outside the tested Oniguruma subset (see `validate(_:)` for the reason).
    public init?(_ pattern: String) {
        switch Self.parse(pattern) {
        case .success(let n):
            var code: [Op] = []
            Self.emit(n, into: &code)
            code.append(.accept)
            program = code
        case .failure: return nil
        }
    }

    /// Validates `pattern` against the tested Oniguruma subset: returns `nil` if accepted, or a human-readable reason
    /// why the pattern is refused.
    public static func validate(_ pattern: String) -> String? {
        switch parse(pattern) {
        case .success: return nil
        case .failure(let message): return message
        }
    }

    private enum ParseResult { case success(Node), failure(String) }

    private static func parse(_ pattern: String) -> ParseResult {
        var p = Parser(cps: pattern.unicodeScalars.map(\.value))
        guard let n = p.alternation() else {
            return .failure(p.error ?? "invalid pattern")
        }
        if let err = p.error { return .failure(err) }
        if p.i < p.cps.count {
            let ch = UnicodeScalar(p.cps[p.i]).map(String.init) ?? "?"
            return .failure("unexpected '\(ch)' at code point \(p.i)")
        }
        return .success(n)
    }

    /// The first match at or after `from` in `s` (code points), as a range of code point indices.
    public func search(_ s: [UInt32], from: Int = 0) -> Range<Int>? {
        search(s, from: from, retryLimit: Self.searchRetryLimit).match
    }

    @_spi(Test)
    public func searchForTest(
        _ s: [UInt32],
        from: Int = 0,
        retryLimit: Int
    ) -> (match: Range<Int>?, exhausted: Bool) {
        search(s, from: from, retryLimit: retryLimit)
    }

    private func search(
        _ s: [UInt32],
        from: Int,
        retryLimit: Int
    ) -> (match: Range<Int>?, exhausted: Bool) {
        guard from >= 0, from <= s.count, retryLimit > 0 else {
            return (nil, retryLimit <= 0)
        }

        var m = Matcher(code: program, s: s, remaining: retryLimit)
        return m.search(from: from)
    }

    struct Parser {
        enum Lookbehind { case none, positive, negative }

        let cps: [UInt32]
        var i = 0
        var error: String?
        var depth = 0
        var lookbehind = Lookbehind.none

        mutating func fail(_ message: String) -> Never? {
            if error == nil { error = message }
            return nil
        }

        func peek(_ c: Character) -> Bool { i < cps.count && cps[i] == c.unicodeScalars.first!.value }
        mutating func eat(_ c: Character) -> Bool { if peek(c) { i += 1; return true }; return false }

        private func isQuantifierStart() -> Bool {
            guard i < cps.count else { return false }
            let c = cps[i]
            return c == 0x2A || c == 0x2B || c == 0x3F || c == 0x7B   // * + ? {
        }

        mutating func alternation() -> Node? {
            var branches: [Node] = []
            repeat {
                guard let s = sequence() else { return nil }
                branches.append(s)
            } while eat("|")
            return branches.count == 1 ? branches[0] : .alt(branches)
        }

        mutating func sequence() -> Node? {
            var items: [Node] = []
            // In a lookbehind, preserve the parser's string runs. A control
            // escape is a separate code-point token, even next to a literal.
            var run: [UInt32] = []
            func flush() {
                if run.isEmpty { return }
                items.append(run.count == 1 ? .scalar(.char(run[0])) : .literal(run))
                run = []
            }
            while i < cps.count, !peek("|"), !peek(")") {
                let token = cps[i]
                guard var node = atom() else { return nil }
                let quantified = isQuantifierStart()
                if quantified {
                    guard node.isRepeatable else {
                        _ = fail("cannot quantify zero-width assertion")
                        return nil
                    }
                    guard let (lo, hi, greedy) = quantifier() else { return nil }
                    if lo >= 2, node.canMatchEmpty {
                        _ = fail("repeat minimum >= 2 on a pattern that can match empty is not supported")
                        return nil
                    }
                    node = lookbehind == .none ? .loop(node, min: lo, max: hi, greedy: greedy)
                                               : node.repeatedInLookbehind(lo, hi, greedy)
                    if isQuantifierStart() {
                        _ = fail("chained quantifier is not supported")
                        return nil
                    }
                }
                if lookbehind != .none, case .scalar(.char(let c)) = node, token != 0x28,
                   token != 0x5C || Self.isEscapableASCIIPunct(c) {
                    run.append(c)
                    // {1} leaves the token intact but ends the run.
                    if quantified { flush() }
                    continue
                }
                flush()
                items.append(node)
            }
            flush()
            return items.count == 1 ? items[0] : .seq(items)
        }

        mutating func quantifier() -> (Int, Int?, Bool)? {
            let bounds: (Int, Int?)
            var allowsLazy = true
            if eat("*") {
                bounds = (0, nil)
            } else if eat("+") {
                bounds = (1, nil)
            } else if eat("?") {
                bounds = (0, 1)
            } else if eat("{") {
                guard let lo = number() else {
                    if error == nil { _ = fail("malformed repeat quantifier") }
                    return nil
                }
                let hi: Int?
                if eat(",") {
                    if peek("}") {
                        hi = nil   // {m,}: no maximum
                    } else {
                        guard let upper = number() else {
                            if error == nil { _ = fail("malformed repeat quantifier") }
                            return nil
                        }
                        hi = upper
                    }
                } else {
                    hi = lo
                    // In Oniguruma, `{m}?` is a chained optional repeat `(?:x{m})?`, not a lazy repeat.
                    allowsLazy = false
                }
                guard eat("}") else {
                    _ = fail("malformed repeat quantifier")
                    return nil
                }
                if let hi, hi < lo {
                    _ = fail("repeat range has maximum smaller than minimum")
                    return nil
                }
                bounds = (lo, hi)
            } else {
                return nil
            }
            let greedy = allowsLazy ? !eat("?") : true
            return (bounds.0, bounds.1, greedy)
        }

        mutating func number() -> Int? {
            var n: Int?
            while i < cps.count, (0x30...0x39).contains(cps[i]) {
                let next = (n ?? 0) * 10 + Int(cps[i] - 0x30)   // never past maxRepeat * 10: no overflow
                guard next <= Regex.maxRepeat else {
                    _ = fail("repeat count exceeds \(Regex.maxRepeat)")
                    return nil
                }
                n = next
                i += 1
            }
            return n
        }

        mutating func atom() -> Node? {
            guard i < cps.count else { return nil }
            let c = cps[i]
            switch c {
            case 0x2A, 0x2B, 0x3F, 0x7B:   // * + ? {
                let ch = UnicodeScalar(c).map(String.init) ?? "?"
                _ = fail("quantifier '\(ch)' has no target")
                return nil
            case 0x5D, 0x7D:   // ] }
                let ch = UnicodeScalar(c).map(String.init) ?? "?"
                _ = fail("unexpected unescaped '\(ch)'; escape as '\\\(ch)'")
                return nil
            case 0x2E:   // .
                i += 1
                return .scalar(.any)
            case 0x5E:   // ^
                i += 1
                return .anchor(.lineStart)
            case 0x24:   // $
                i += 1
                return .anchor(.lineEnd)
            case 0x28:   // (
                i += 1
                depth += 1
                defer { depth -= 1 }
                guard depth <= Regex.maxGroupDepth else {
                    _ = fail("group nesting exceeds \(Regex.maxGroupDepth)")
                    return nil
                }
                var look: (ahead: Bool, negated: Bool)?
                var capturing = false
                if eat("?") {
                    let ahead = !eat("<")
                    if ahead, eat(":") {
                        // non-capturing group
                    } else if eat("=") {
                        look = (ahead, false)
                    } else if eat("!") {
                        look = (ahead, true)
                    } else {
                        _ = fail("unsupported group syntax")
                        return nil
                    }
                } else {
                    capturing = true
                }
                if capturing, lookbehind == .negative {
                    _ = fail("capturing group inside negative lookbehind is not supported; use '(?:...)'")
                    return nil
                }
                if look != nil, lookbehind != .none {
                    _ = fail("lookaround inside lookbehind is not supported")
                    return nil
                }
                let savedLB = lookbehind
                if let l = look, !l.ahead {
                    lookbehind = l.negated ? .negative : .positive
                }
                defer { lookbehind = savedLB }
                guard let inner = alternation() else { return nil }
                guard eat(")") else {
                    _ = fail("unterminated group '('")
                    return nil
                }
                if let l = look {
                    if l.ahead { return .look(inner, behind: nil, negated: l.negated) }
                    guard Width.validLookbehind(inner) else {
                        _ = fail("lookbehind exceeds \(Width.limit) code points")
                        return nil
                    }
                    return Width.assertion(inner, negated: l.negated)
                }
                if capturing && lookbehind == .positive { return .capture(inner) }
                return inner
            case 0x5B:   // [
                i += 1
                return parseCharClass()
            case 0x5C:   // \
                return parseOutsideEscape()
            default:
                i += 1
                return .scalar(.char(c))
            }
        }

        private func isClassIntersection() -> Bool {
            cps[i] == 0x26 && i + 1 < cps.count && cps[i + 1] == 0x26
        }

        mutating func parseCharClass() -> Node? {
            let negated = eat("^")
            var items: [Item] = []
            while i < cps.count, !peek("]") {
                if peek("[") {
                    _ = fail("unescaped '[' in character class; escape as '\\['")
                    return nil
                }
                if isClassIntersection() {
                    _ = fail("character class intersection '&&' is not supported")
                    return nil
                }
                guard let a = classAtom() else { return nil }
                if peek("-"), i + 1 < cps.count, cps[i + 1] != 0x5D {
                    guard case .char(let lo) = a else {
                        _ = fail("character class shorthand cannot be a range endpoint")
                        return nil
                    }
                    i += 1   // consume '-'
                    if peek("[") {
                        _ = fail("unescaped '[' in character class; escape as '\\['")
                        return nil
                    }
                    if isClassIntersection() {
                        _ = fail("character class intersection '&&' is not supported")
                        return nil
                    }
                    guard let b = classAtom() else { return nil }
                    guard case .char(let hi) = b else {
                        _ = fail("character class shorthand cannot be a range endpoint")
                        return nil
                    }
                    guard lo <= hi else {
                        _ = fail("character class range is empty (start > end)")
                        return nil
                    }
                    items.append(.range(lo, hi))
                } else {
                    items.append(a)
                }
            }
            guard eat("]") else {
                _ = fail("unterminated character class '['")
                return nil
            }
            guard !items.isEmpty else {
                _ = fail("empty character class")
                return nil
            }
            return .scalar(.set(items, negated: negated))
        }

        private static func isEscapableASCIIPunct(_ e: UInt32) -> Bool {
            guard (0x20...0x7E).contains(e) else { return false }
            let isAlnum = (0x30...0x39).contains(e) || (0x41...0x5A).contains(e) || (0x61...0x7A).contains(e)
            return !isAlnum
        }

        mutating func parseOutsideEscape() -> Node? {
            i += 1   // consume '\'
            guard i < cps.count else {
                _ = fail("trailing backslash")
                return nil
            }
            let e = cps[i]
            i += 1
            switch e {
            case 0x77: return .scalar(.word(negated: false))               // \w
            case 0x57: return .scalar(.word(negated: true))                // \W
            case 0x64: return .scalar(.set([.digit], negated: false))      // \d
            case 0x44: return .scalar(.set([.nonDigit], negated: false))   // \D
            case 0x73: return .scalar(.set([.space], negated: false))      // \s
            case 0x53: return .scalar(.set([.nonSpace], negated: false))   // \S
            case 0x62:                                            // \b
                guard lookbehind == .none else {
                    _ = fail("word boundary '\\b' inside lookbehind is not supported")
                    return nil
                }
                return .anchor(.wordBoundary)
            case 0x42:                                            // \B
                guard lookbehind == .none else {
                    _ = fail("word boundary '\\B' inside lookbehind is not supported")
                    return nil
                }
                return .anchor(.nonWordBoundary)
            case 0x6E: return .scalar(.char(0x0A))                         // \n
            case 0x74: return .scalar(.char(0x09))                         // \t
            case 0x72: return .scalar(.char(0x0D))                         // \r
            case _ where Self.isEscapableASCIIPunct(e):
                return .scalar(.char(e))
            default:
                let ch = UnicodeScalar(e).map(String.init) ?? "?"
                _ = fail("unsupported escape '\\\(ch)'")
                return nil
            }
        }

        /// A character or an escape inside `[...]` (`\w \W \d \D \s \S`, `\n \t \r`, or an escaped ASCII punctuation).
        mutating func classAtom() -> Item? {
            guard i < cps.count else { return nil }
            let c = cps[i]
            i += 1
            guard c == 0x5C else { return .char(c) }
            guard i < cps.count else {
                _ = fail("trailing backslash")
                return nil
            }
            let e = cps[i]
            i += 1
            switch e {
            case 0x77: return .word        // \w
            case 0x57: return .nonWord     // \W
            case 0x64: return .digit       // \d
            case 0x44: return .nonDigit    // \D
            case 0x73: return .space       // \s
            case 0x53: return .nonSpace    // \S
            case 0x6E: return .char(0x0A)  // \n
            case 0x74: return .char(0x09)  // \t
            case 0x72: return .char(0x0D)  // \r
            case 0x62, 0x42:               // \b, \B
                _ = fail("word boundary escape is not supported inside character class")
                return nil
            case _ where Self.isEscapableASCIIPunct(e):
                return .char(e)
            default:
                let ch = UnicodeScalar(e).map(String.init) ?? "?"
                _ = fail("unsupported escape '\\\(ch)'")
                return nil
            }
        }
    }

    // Branches point at the next alternative. The two delimited instructions
    // (loop and look) point past their bodies, so counts never expand the program.
    private enum Op {
        case scan(Scalar, min: Int, max: Int), anchor(Anchor)
        case branch(Int), jump(Int)
        case loop(Int, Int?, Bool, end: Int), again
        case look(Width?, Bool, end: Int), asserted
        case accept
    }

    /// Only compilation follows the parser's bounded group nesting. Sequences
    /// and alternatives of any length compile and execute left to right.
    private static func emit(_ node: Node, into code: inout [Op]) {
        switch node {
        case .scalar(let atom): code.append(.scan(atom, min: 1, max: 1))
        case .literal(let text):
            for c in text { code.append(.scan(.char(c), min: 1, max: 1)) }
        case .anchor(let a): code.append(.anchor(a))
        case .capture(let body): emit(body, into: &code)
        case .seq(let nodes):
            for n in nodes { emit(n, into: &code) }
        case .alt(let nodes):
            var exits: [Int] = []
            for (i, n) in nodes.enumerated() {
                if i == nodes.count - 1 {
                    emit(n, into: &code)
                } else {
                    let split = code.count
                    code.append(.branch(0))
                    emit(n, into: &code)
                    exits.append(code.count)
                    code.append(.jump(0))
                    code[split] = .branch(code.count)
                }
            }
            for pc in exits { code[pc] = .jump(code.count) }
        case .loop(let body, let lo, let hi, let greedy):
            if greedy, case .scalar(let atom) = body {
                code.append(.scan(atom, min: lo, max: hi ?? Int.max))
                return
            }
            let pc = code.count
            code.append(.loop(lo, hi, greedy, end: 0))
            emit(body, into: &code)
            code.append(.again)
            code[pc] = .loop(lo, hi, greedy, end: code.count)
        case .look(let body, let behind, let negated):
            let pc = code.count
            code.append(.look(behind, negated, end: 0))
            emit(body, into: &code)
            code.append(.asserted)
            code[pc] = .look(behind, negated, end: code.count)
        }
    }

    private struct Matcher {
        let code: [Op]
        let s: [UInt32]
        var remaining: Int

        // A saved choice points back to its enclosing iteration or assertion.
        // Older frames never change underneath it, even across nested repeats.
        struct Cursor {
            var pc: Int
            var pos: Int
            var parent: Int = -1
            var count = 0
        }

        enum Frame {
            case retry(Cursor)
            case shorter(Cursor, minimum: Int)
            case iteration(Cursor, lazyExitTried: Bool)
            case assertion(Cursor, start: Int, earliest: Int)
        }
        var stack: [Frame] = []

        mutating func search(from: Int) -> (match: Range<Int>?, exhausted: Bool) {
            for start in from...s.count {
                var state = Cursor(pc: 0, pos: start)
                // Lookbehind cannot contain a lookaround. Only its consuming
                // instructions stop here. Anchors still see the original input.
                var limit = s.count
                run: while true {
                    guard remaining > 0 else { return (nil, true) }
                    remaining -= 1
                    let i = state.pos
                    switch code[state.pc] {
                    case .scan(let atom, let lo, let hi):
                        // One frame represents every shorter match of a greedy
                        // scalar run. Charge each probe to the shared budget.
                        let stop = i + min(hi, limit - i)
                        guard stop - i >= lo else { break }
                        while state.pos < stop {
                            if state.pos != i {
                                guard remaining > 0 else { return (nil, true) }
                                remaining -= 1
                            }
                            guard atom.matches(s[state.pos]) else { break }
                            state.pos += 1
                        }
                        guard state.pos - i >= lo else { break }
                        state.pc += 1
                        if state.pos - i > lo { stack.append(.shorter(state, minimum: i + lo)) }
                        continue
                    case .anchor(let kind):
                        guard anchor(kind, i) else { break }
                        state.pc += 1
                        continue
                    case .branch(let other):
                        stack.append(.retry(Cursor(pc: other, pos: i, parent: state.parent)))
                        state.pc += 1
                        continue
                    case .jump(let pc):
                        state.pc = pc
                        continue
                    case .loop(let lo, let hi, let greedy, let end):
                        let exit = Cursor(pc: end, pos: i, parent: state.parent)
                        if state.count == hi { state = exit; continue }
                        let optional = state.count >= lo
                        if optional && greedy { stack.append(.retry(exit)) }
                        let body = Cursor(pc: state.pc + 1, pos: i, parent: stack.count)
                        stack.append(.iteration(state, lazyExitTried: optional && !greedy))
                        if optional && !greedy {
                            stack.append(.retry(body))
                            state = exit
                        } else {
                            state = body
                        }
                        continue
                    case .again:
                        guard case .iteration(let previous, let tried) = stack[state.parent] else {
                            preconditionFailure("unbalanced repeat")
                        }
                        if state.parent == stack.count - 1 { stack.removeLast() }
                        if i == previous.pos {
                            // Empty iteration ends this loop. A lazy repeat
                            // already tried the continuation at this position.
                            if tried { break }
                            state.parent = previous.parent
                            state.pc += 1
                        } else {
                            state = previous
                            state.pos = i
                            state.count += 1
                        }
                        continue
                    case .look(let behind, let negated, let end):
                        let last = i - (behind?.min ?? 0)
                        if last < 0 {
                            guard negated else { break }
                            state.pc = end
                            continue
                        }
                        let earliest = behind.map { max(0, i - ($0.max ?? i)) } ?? i
                        if behind != nil { limit = i }
                        stack.append(.assertion(state, start: last, earliest: earliest))
                        state = Cursor(pc: state.pc + 1, pos: last, parent: stack.count - 1)
                        continue
                    case .asserted:
                        guard case .assertion(let outer, _, _) = stack[state.parent],
                              case .look(let behind, let negated, let end) = code[outer.pc] else {
                            preconditionFailure("unbalanced assertion")
                        }
                        if behind != nil && i != outer.pos { break }
                        // Assertions are atomic. Drop every alternative inside
                        // the assertion and restore its original input position.
                        stack.removeSubrange(state.parent...)
                        limit = s.count
                        if negated { break }
                        state = outer
                        state.pc = end
                        continue
                    case .accept:
                        return (start..<i, false)
                    }

                    // Failure. Only an exhausted assertion body can satisfy
                    // a negative assertion. Running out of budget returns above.
                    while let frame = stack.popLast() {
                        switch frame {
                        case .retry(let next):
                            state = next
                            continue run
                        case .shorter(let next, let minimum):
                            state = next
                            state.pos -= 1
                            if state.pos > minimum { stack.append(.shorter(state, minimum: minimum)) }
                            continue run
                        case .iteration:
                            continue
                        case .assertion(let outer, let candidate, let earliest):
                            if candidate > earliest {
                                stack.append(.assertion(outer, start: candidate - 1, earliest: earliest))
                                state = Cursor(pc: outer.pc + 1, pos: candidate - 1, parent: stack.count - 1)
                                continue run
                            }
                            limit = s.count
                            if case .look(_, true, let end) = code[outer.pc] {
                                state = outer
                                state.pc = end
                                continue run
                            }
                        }
                    }
                    break
                }
            }
            return (nil, false)
        }

        func anchor(_ kind: Anchor, _ i: Int) -> Bool {
            switch kind {
            case .lineStart: return i == 0 || (i < s.count && s[i - 1] == 0x0A)
            case .lineEnd: return i == s.count || s[i] == 0x0A
            case .wordBoundary, .nonWordBoundary:
                let left = i > 0 && Unicode.isWord(s[i - 1])
                let right = i < s.count && Unicode.isWord(s[i])
                return (left != right) == (kind == .wordBoundary)
            }
        }

        static func contains(_ items: [Item], _ c: UInt32) -> Bool {
            items.contains {
                switch $0 {
                case .char(let x): x == c
                case .range(let lo, let hi): (lo...hi).contains(c)
                case .word: Unicode.isWord(c)
                case .nonWord: !Unicode.isWord(c)
                case .digit: Unicode.isDigit(c)
                case .nonDigit: !Unicode.isDigit(c)
                case .space: Unicode.isSpace(c)
                case .nonSpace: !Unicode.isSpace(c)
                }
            }
        }
    }
}
