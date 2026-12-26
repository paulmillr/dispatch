import Foundation

/// What an editor keeps about its text while it is typed in, moved on by each edit instead of read again from all of it:
/// where the lines start, and which characters need their colours painted. The Mac's and the phone's editors share it.
public struct FileTextTracking: Sendable {
    /// Where each line starts (UTF-16); an empty text has one line.
    public private(set) var lineStarts: [Int]
    private var length: Int
    private var painted: [SyntaxScanner.Token] = []
    private var paintedLength = 0
    /// What was typed over since the last painting: its characters are new, whatever their tokens.
    private var touched: NSRange?

    public init(_ text: NSString) {
        length = text.length
        lineStarts = [0]
        Self.append(NSRange(location: 0, length: text.length), of: text, to: &lineStarts)
    }

    /// `range` of `text` took the place of `range.length - delta` characters.
    public mutating func edited(_ range: NSRange, delta: Int, in text: NSString) {
        length = text.length
        let end = NSMaxRange(range), oldEnd = end - delta
        // A start follows its newline: those after a replaced one go, those further on move.
        let first = lineStarts.partition { $0 > range.location }, last = lineStarts.partition { $0 > oldEnd }
        var added: [Int] = []
        Self.append(range, of: text, to: &added)
        if delta != 0 { for index in last..<lineStarts.count { lineStarts[index] += delta } }
        lineStarts.replaceSubrange(first..<last, with: added)
        func moved(_ position: Int) -> Int { position >= oldEnd ? position + delta : min(position, end) }
        touched = touched.map { old in
            let start = moved(old.location)
            return NSUnionRange(range, NSRange(location: start, length: max(0, moved(NSMaxRange(old)) - start)))
        } ?? range
    }

    /// The 1-based line holding `location`.
    public func line(of location: Int) -> Int { max(1, lineStarts.partition { $0 > location }) }

    /// What to paint for `tokens`, the whole text's now: `range` loses its colours and `tokens` give theirs. The rest is
    /// as painted before, only moved. `whole`: everything again (another palette, marks over the colours).
    public mutating func paint(_ tokens: [SyntaxScanner.Token], whole: Bool = false)
        -> (range: NSRange, tokens: ArraySlice<SyntaxScanner.Token>) {
        defer {
            painted = tokens
            paintedLength = length
            touched = nil
        }
        guard !whole else { return (NSRange(location: 0, length: length), tokens[...]) }
        // Never coloured: nothing to take away.
        if tokens.isEmpty, painted.isEmpty { return (NSRange(location: 0, length: 0), []) }
        let delta = length - paintedLength, edit = touched ?? NSRange(location: length, length: 0)
        var from = 0
        while from < min(tokens.count, painted.count), tokens[from] == painted[from],
              NSMaxRange(tokens[from].range) <= edit.location { from += 1 }
        var to = tokens.count, old = painted.count
        while to > from, old > from, tokens[to - 1].range.location >= NSMaxRange(edit),
              tokens[to - 1].role == painted[old - 1].role, tokens[to - 1].range.length == painted[old - 1].range.length,
              tokens[to - 1].range.location == painted[old - 1].range.location + delta { to -= 1; old -= 1 }
        let start = from > 0 ? NSMaxRange(tokens[from - 1].range) : 0
        let end = to < tokens.count ? tokens[to].range.location : length
        return (NSRange(location: start, length: max(0, end - start)), tokens[from..<to])
    }

    private static func append(_ range: NSRange, of text: NSString, to starts: inout [Int]) {
        var rest = range
        while rest.length > 0 {
            let found = text.range(of: "\n", options: .literal, range: rest)
            guard found.location != NSNotFound else { return }
            starts.append(NSMaxRange(found))
            rest = NSRange(location: NSMaxRange(found), length: NSMaxRange(range) - NSMaxRange(found))
        }
    }
}

private extension [Int] {
    /// The first index of these ascending numbers that `past` holds for; the count when none.
    func partition(_ past: (Int) -> Bool) -> Int {
        var low = 0, high = count
        while low < high {
            let middle = (low + high) / 2
            if past(self[middle]) { high = middle } else { low = middle + 1 }
        }
        return low
    }
}
