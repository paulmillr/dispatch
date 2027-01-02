import CoreText
import Foundation

extension GitMessage {
    /// `text`'s first `lines` at `width` in `font`, ending early enough on the last one with words for "… " and `more` (in
    /// `moreFont`) after them; nil when it has no more lines than that.
    public static func cut(_ text: String, lines: Int, width: CGFloat, font: CTFont, more: String, moreFont: CTFont) -> String? {
        let key = NSAttributedString.Key(kCTFontAttributeName as String)
        func measured(_ string: String, _ font: CTFont) -> CGFloat {
            CTLineGetTypographicBounds(CTLineCreateWithAttributedString(NSAttributedString(string: string, attributes: [key: font])), nil, nil, nil)
        }
        func setter(_ string: String) -> CTTypesetter {
            CTTypesetterCreateWithAttributedString(NSAttributedString(string: string, attributes: [key: font]))
        }
        var shown: [String] = [], left = lines
        var full = true
        for paragraph in text.split(separator: "\n", omittingEmptySubsequences: false) {
            guard left > 0 else { full = false; break }
            guard !paragraph.isEmpty else { shown.append(""); left -= 1; continue }
            let string = String(paragraph) as NSString, typesetter = setter(string as String)
            var start = 0
            while start < string.length, left > 0 {
                let count = max(1, CTTypesetterSuggestLineBreak(typesetter, start, Double(width)))
                // A paragraph's lines stay one string: the view wraps it where this did.
                if start == 0 { shown.append("") }
                shown[shown.count - 1] += string.substring(with: NSRange(location: start, length: min(count, string.length - start)))
                start += count
                left -= 1
                if left == 0, start < string.length { full = false }
            }
            if !full { break }
        }
        guard !full else { return nil }
        while shown.last?.allSatisfy(\.isWhitespace) == true { shown.removeLast() }
        guard var last = shown.popLast() else { return nil }
        // The last line as the view wraps it, for the room left on it.
        let room = width - measured("… ", font) - measured(more, moreFont) - 2
        let string = last as NSString, typesetter = setter(last)
        var start = 0
        while true {
            let count = max(1, CTTypesetterSuggestLineBreak(typesetter, start, Double(width)))
            if start + count >= string.length { break }
            start += count
        }
        let before = string.substring(to: start)
        var line = string.substring(from: start)
        while measured(line, font) > room, let space = line.dropLast().lastIndex(of: " ") { line = String(line[..<space]) }
        while measured(line, font) > room, !line.isEmpty { line.removeLast() }
        last = before + line
        while let end = last.last, end.isWhitespace || end == "," || end == ";" || end == ":" || end == "." { last.removeLast() }
        return (shown + [last]).joined(separator: "\n")
    }
}
