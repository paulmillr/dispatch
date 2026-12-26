import Foundation

/// How a text file's bytes hold its text, so an edited file is written back as it was: its encoding, byte-order mark and
/// line endings. A file is editable only if writing its own text back gives its own bytes (`read`).
public struct FileTextFormat: Hashable, Sendable, Codable {
    public enum Encoding: String, Hashable, Sendable, Codable {
        case utf8, utf8BOM, utf16LE, utf16BE, latin1

        public var title: String {
            switch self {
            case .utf8, .utf8BOM: "UTF-8"
            case .utf16LE, .utf16BE: "UTF-16"
            case .latin1: "Latin-1"
            }
        }
    }

    public var encoding: Encoding
    /// Every line ends in CRLF: the text holds plain newlines and `bytes` puts the CRs back. A file with mixed endings
    /// keeps them in its text as they are.
    public var crlf: Bool

    public init(encoding: Encoding = .utf8, crlf: Bool = false) {
        self.encoding = encoding
        self.crlf = crlf
    }

    /// `data`'s text and format; nil when it is not text, or could not be written back byte for byte.
    public static func read(_ data: Data) -> (text: String, format: FileTextFormat)? {
        let encoding: Encoding
        let decoded: String?
        if data.starts(with: [0xFF, 0xFE]) {
            (encoding, decoded) = (.utf16LE, String(data: data.dropFirst(2), encoding: .utf16LittleEndian))
        } else if data.starts(with: [0xFE, 0xFF]) {
            (encoding, decoded) = (.utf16BE, String(data: data.dropFirst(2), encoding: .utf16BigEndian))
        } else if let text = FilePreviewContent.text(data) {
            (encoding, decoded) = (data.starts(with: [0xEF, 0xBB, 0xBF]) ? .utf8BOM : .utf8, text)
        } else if FilePreviewContent.otherEncoding(data + [0x0A]) == .latin1 {
            // With a newline after it: this is the whole file, so a last letter is not the start of a cut UTF-8 one.
            (encoding, decoded) = (.latin1, String(data: data, encoding: .isoLatin1))
        } else {
            return nil
        }
        guard var text = decoded, !text.utf8.contains(0) else { return nil }
        let crlf = endsInCRLF(text)
        if crlf { text = text.replacingOccurrences(of: "\r\n", with: "\n") }
        let format = FileTextFormat(encoding: encoding, crlf: crlf)
        guard format.bytes(text) == data else { return nil }
        return (text, format)
    }

    /// `text` as this format's bytes; nil when the encoding cannot hold a character of it (Latin-1).
    public func bytes(_ text: String) -> Data? {
        let text = crlf ? text.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\n", with: "\r\n") : text
        return switch encoding {
        case .utf8: Data(text.utf8)
        case .utf8BOM: Data([0xEF, 0xBB, 0xBF]) + Data(text.utf8)
        case .utf16LE: text.data(using: .utf16LittleEndian).map { Data([0xFF, 0xFE]) + $0 }
        case .utf16BE: text.data(using: .utf16BigEndian).map { Data([0xFE, 0xFF]) + $0 }
        case .latin1: text.data(using: .isoLatin1, allowLossyConversion: false)
        }
    }

    /// There are line ends, and each is a CR and a newline.
    private static func endsInCRLF(_ text: String) -> Bool {
        var previous: UInt8 = 0, found = false
        for byte in text.utf8 {
            if (byte == 0x0A) != (previous == 0x0D) { return false }
            if byte == 0x0A { found = true }
            previous = byte
        }
        return found && previous != 0x0D
    }
}

/// One change to a text and where the selection goes, in UTF-16 as the text views count.
public struct FileTextChange: Equatable, Sendable {
    public var range: NSRange
    public var text: String
    public var selection: NSRange

    public init(range: NSRange, text: String, selection: NSRange) {
        self.range = range
        self.text = text
        self.selection = selection
    }
}

/// What Return, Tab and Shift-Tab do in the editor, on the Mac and the phone alike.
public enum FileIndent {
    /// What one level is in `text`: a tab, or the spaces its lines step in by. Four spaces when nothing is indented.
    public static func unit(of text: String) -> String {
        var tabs = 0, spaced = 0, steps: [Int: Int] = [:], previous = 0, lines = 0
        for line in text.utf8.split(separator: 0x0A, omittingEmptySubsequences: true) {
            lines += 1
            if lines > 2_000 { break }
            if line.first == 0x09 { tabs += 1; continue }
            let width = line.prefix { $0 == 0x20 }.count
            guard width < line.count else { continue }
            if width > 0 { spaced += 1 }
            // One space more is a comment's or a list's alignment, not a level.
            if width > previous + 1 { steps[width - previous, default: 0] += 1 }
            previous = width
        }
        if tabs > spaced { return "\t" }
        let step = steps.max { ($0.value, $1.key) < ($1.value, $0.key) }?.key ?? 4
        return String(repeating: " ", count: min(step, 8))
    }

    /// Return: the new line starts as deep as this one, never deeper than the caret stood.
    public static func newline(in text: NSString, selection: NSRange) -> FileTextChange {
        let start = lineStart(in: text, at: selection.location)
        var end = start
        while end < selection.location, isBlank(text.character(at: end)) { end += 1 }
        let inserted = "\n" + text.substring(with: NSRange(location: start, length: end - start))
        return FileTextChange(range: selection, text: inserted,
                              selection: NSRange(location: selection.location + inserted.utf16.count, length: 0))
    }

    /// Tab: one level at the caret (spaces up to the next stop), or every selected line one level in.
    public static func indent(in text: NSString, selection: NSRange, unit: String) -> FileTextChange {
        guard text.rangeOfCharacter(from: .newlines, options: [], range: selection).location != NSNotFound else {
            let column = selection.location - lineStart(in: text, at: selection.location)
            let inserted = unit == "\t" ? unit : String(repeating: " ", count: unit.count - column % unit.count)
            return FileTextChange(range: selection, text: inserted,
                                  selection: NSRange(location: selection.location + inserted.utf16.count, length: 0))
        }
        return shift(text, selection) { $0.isEmpty ? $0 : unit + $0 }
    }

    /// Shift-Tab: every line the selection touches one level out; nil when none is indented.
    public static func outdent(in text: NSString, selection: NSRange, unit: String) -> FileTextChange? {
        let change = shift(text, selection) { line in
            if line.hasPrefix("\t") { return String(line.dropFirst()) }
            let width = unit == "\t" ? 4 : unit.count
            return String(line.dropFirst(min(width, line.prefix { $0 == " " }.count)))
        }
        return change.text == text.substring(with: change.range) ? nil : change
    }

    /// Text from elsewhere takes the editor's plain newlines; `FileTextFormat.bytes` writes the file's own.
    public static func pasted(_ text: String) -> String {
        text.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
    }

    private static func shift(_ text: NSString, _ selection: NSRange, _ change: (String) -> String) -> FileTextChange {
        let start = lineStart(in: text, at: selection.location)
        var end = NSMaxRange(selection)
        // A selection up to a line's start does not take that line.
        if selection.length > 0, end > start, text.character(at: end - 1) == 0x0A { end -= 1 }
        while end < text.length, text.character(at: end) != 0x0A { end += 1 }
        let range = NSRange(location: start, length: end - start)
        let old = text.substring(with: range).components(separatedBy: "\n")
        let new = old.map(change)
        let moved = new.joined(separator: "\n")
        if selection.length == 0 {
            let delta = moved.utf16.count - range.length
            return FileTextChange(range: range, text: moved,
                                  selection: NSRange(location: max(start, selection.location + delta), length: 0))
        }
        return FileTextChange(range: range, text: moved, selection: NSRange(location: start, length: moved.utf16.count))
    }

    private static func lineStart(in text: NSString, at location: Int) -> Int {
        var start = location
        while start > 0, text.character(at: start - 1) != 0x0A { start -= 1 }
        return start
    }

    private static func isBlank(_ unit: unichar) -> Bool { unit == 0x20 || unit == 0x09 }
}

/// A new file's name, as New File takes it.
public enum FileNaming {
    /// Why `name` cannot name a file in one folder; nil when it can.
    public static func problem(_ name: String) -> String? {
        if name.isEmpty { return "Type a name" }
        if name == "." || name == ".." { return "“\(name)” names a folder" }
        if name.contains("/") { return "A name cannot contain “/”" }
        if ShellPathTyping.hasControlCharacters(name) { return "A name cannot contain control characters" }
        if name.utf8.count > 255 { return "The name is too long" }
        return nil
    }
}
