import Foundation

/// The bytes of an untracked file, interpreted identically on both clients. Reads and their bounds belong to the
/// adapters; a cut text file contributes only whole lines, and git's binary probe examines the first 8,000 bytes.
public enum GitContent {
    public static let binaryProbe = 8_000

    public static func isBinary(_ data: Data) -> Bool { data.prefix(binaryProbe).contains(0) }

    public static func lineCount(_ data: Data) -> Int {
        let newlines = data.reduce(0) { $1 == 0x0a ? $0 + 1 : $0 }
        return newlines + (data.last.map { $0 == 0x0a ? 0 : 1 } ?? 0)
    }

    public static func wholeLines(_ data: Data) -> Data {
        guard let last = data.lastIndex(of: 0x0a) else { return Data() }
        return data[...last]
    }

    public static func untracked(path: String, data: Data, size: UInt64) -> GitDiff {
        if isBinary(data) { return GitDiff(path: path, text: "", binary: true, oldSize: nil, newSize: size) }
        let truncated = UInt64(data.count) < size
        let slice = truncated ? wholeLines(data) : data
        var rawLines = slice.split(separator: 0x0a, omittingEmptySubsequences: false)
        let endsInNewline = rawLines.last?.isEmpty == true
        if endsInNewline { rawLines.removeLast() }
        let lines = rawLines.map { line -> String in
            let stripped = line.last == 0x0d ? line.dropLast() : line[...]
            return String(decoding: stripped, as: UTF8.self)
        }
        let oldHeader = quotedPath("a/", path), newHeader = quotedPath("b/", path)
        var text = "diff --git \(oldHeader) \(newHeader)\nnew file mode 100644\n--- /dev/null\n+++ \(newHeader)\n"
        if !lines.isEmpty {
            text += "@@ -0,0 +1\(lines.count == 1 ? "" : ",\(lines.count)") @@\n"
            text += lines.map { "+" + $0 + "\n" }.joined()
            if !endsInNewline, !truncated { text += "\\ No newline at end of file\n" }
        }
        return GitDiff(path: path, text: text, oldSize: nil, newSize: size, truncated: truncated)
    }

    /// C-quotes a diff header path whenever it holds control characters, quotes, or backslashes, keeping valid UTF-8.
    private static func quotedPath(_ prefix: String, _ path: String) -> String {
        let full = prefix + path
        guard full.utf8.contains(where: { $0 < 0x20 || $0 == 0x7f || $0 == 0x22 || $0 == 0x5c }) else { return full }
        var bytes: [UInt8] = [0x22]
        for byte in full.utf8 {
            switch byte {
            case 0x22: bytes += [0x5c, 0x22]
            case 0x5c: bytes += [0x5c, 0x5c]
            case 0x07: bytes += [0x5c, 0x61]
            case 0x08: bytes += [0x5c, 0x62]
            case 0x09: bytes += [0x5c, 0x74]
            case 0x0a: bytes += [0x5c, 0x6e]
            case 0x0b: bytes += [0x5c, 0x76]
            case 0x0c: bytes += [0x5c, 0x66]
            case 0x0d: bytes += [0x5c, 0x72]
            case 0x00..<0x20, 0x7f:
                let oct = String(byte, radix: 8)
                bytes.append(0x5c)
                bytes += String(repeating: "0", count: max(0, 3 - oct.count)).utf8
                bytes += oct.utf8
            default:
                bytes.append(byte)
            }
        }
        bytes.append(0x22)
        return String(decoding: bytes, as: UTF8.self)
    }
}

/// Whether the working tree is the new side an uncommitted change's diff shows. A staged file changed again belongs to
/// the index: its Source and gaps must use the staged patch, since a working-tree read would quote different lines.
public enum GitSourcePolicy {
    public static func readsWorkingTree(_ change: GitChange, areas: Set<GitChangeArea>) -> Bool {
        change.kind != .deleted && !(change.area == .staged && areas.contains(.unstaged))
    }

    public static func readsWorkingTree(_ change: GitChange, changes: [GitChange]) -> Bool {
        readsWorkingTree(change, areas: Set(changes.filter { $0.path == change.path }.map(\.area)))
    }
}
