import Foundation

/// Literal command words shared by display-only command formatters.
public enum ToolCommandWords {
    /// Recognizes only a bare command name or a canonical system binary path (`/bin/<name>`, `/usr/bin/<name>`).
    public static func systemCommand(_ word: String) -> String? {
        guard !word.isEmpty else { return nil }
        if !word.contains("/") { return word }
        for prefix in ["/bin/", "/usr/bin/"] where word.hasPrefix(prefix) {
            let name = String(word.dropFirst(prefix.count))
            if !name.isEmpty, !name.contains("/") { return name }
        }
        return nil
    }

    private static let metacharacters: Set<UInt8> = Set("$`|&;<>()[]{}*?~#!".utf8)

    /// A deliberately small shell subset: literal words with quotes/escapes.
    /// Operators, expansions, globs and multiline scripts keep their raw display.
    /// Tokenizes raw UTF-8 bytes so combining marks cannot swallow ASCII quotes or shell operators.
    public static func parse(_ command: String) -> [String]? {
        let bytes = Array(command.utf8)
        guard bytes.count <= 8_192,
              !command.unicodeScalars.contains(where: {
                  $0.value < 0x20 && $0.value != 0x09 || (0x7F...0x9F).contains($0.value)
                      || $0.properties.generalCategory == .lineSeparator
                      || $0.properties.generalCategory == .paragraphSeparator
              }) else { return nil }
        var words: [String] = [], word: [UInt8] = [], quote: UInt8?, escaped = false, started = false
        for byte in bytes {
            if escaped {
                guard byte < 0x80 else { return nil }
                word.append(byte); escaped = false; continue
            }
            if let current = quote {
                if byte == current { quote = nil }
                else {
                    if current == 0x22, byte == 0x24 || byte == 0x60 || byte == 0x5C { return nil }
                    word.append(byte)
                }
            } else if byte == 0x5C { escaped = true; started = true }
            else if byte == 0x27 || byte == 0x22 { quote = byte; started = true }
            else if byte == 0x20 || byte == 0x09 {
                if started { words.append(String(decoding: word, as: UTF8.self)); word.removeAll(keepingCapacity: true); started = false }
            } else {
                guard !metacharacters.contains(byte) else { return nil }
                word.append(byte); started = true
            }
        }
        guard quote == nil, !escaped else { return nil }
        if started { words.append(String(decoding: word, as: UTF8.self)) }
        return words
    }

    /// The command after a leading `cd <dir> &&` or `cd <dir>;` that changes
    /// into the directory it already runs in, or nil when there is none.
    public static func droppingRedundantCd(_ command: String, directory: String?) -> String? {
        guard let directory, directory.hasPrefix("/") else { return nil }
        let bytes = Array(command.utf8)
        var start = 0
        while start < bytes.count, bytes[start] == 0x20 || bytes[start] == 0x09 { start += 1 }
        guard bytes.count - start >= 3, bytes[start] == 0x63, bytes[start + 1] == 0x64,
              bytes[start + 2] == 0x20 || bytes[start + 2] == 0x09 else { return nil }
        // Find the first separator outside quotes on the first line using raw UTF-8 bytes.
        var quote: UInt8?, escaped = false, index = start
        var separator: (Int, Int)?
        while index < bytes.count, separator == nil {
            let byte = bytes[index]
            if escaped {
                guard byte < 0x80 else { return nil }
                escaped = false
            } else if let current = quote {
                if byte == current { quote = nil }
                else if current == 0x22, byte == 0x5C { escaped = true }
            } else if byte == 0x0A || byte == 0x0D { return nil }
            else if byte == 0x5C { escaped = true }
            else if byte == 0x27 || byte == 0x22 { quote = byte }
            else if byte == 0x3B { separator = (index, 1) }
            else if byte == 0x26 {
                guard index + 1 < bytes.count, bytes[index + 1] == 0x26 else { return nil }
                separator = (index, 2)
            }
            if separator == nil { index += 1 }
        }
        guard let (sep, length) = separator,
              let words = parse(String(decoding: bytes[start..<sep], as: UTF8.self)),
              words.count == 2, standardized(words[1]) == standardized(directory) else { return nil }
        var restStart = sep + length
        while restStart < bytes.count, bytes[restStart] == 0x20 || bytes[restStart] == 0x09 { restStart += 1 }
        guard restStart < bytes.count else { return nil }
        let first = bytes[restStart]
        guard first != 0x3B, first != 0x26, first != 0x7C else { return nil }
        return String(decoding: bytes[restStart...], as: UTF8.self)
    }

    private static func standardized(_ path: String) -> String {
        path.count > 1 && path.hasSuffix("/") ? String(path.dropLast()) : path
    }
}
