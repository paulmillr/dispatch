import Foundation

/// This checkout's own history, read with git while the mockups render: the branch, its newest commits with their files,
/// what is not committed, and a file's diff coloured for the code font. Nothing of it is kept in the sources, and commits
/// carry no author.
enum Repo {
    struct File: Hashable {
        let path: String
        /// git's status letter; U is an untracked file.
        let letter: String
        let added: Int
        let removed: Int
        var name: String { path.split(separator: "/").last.map(String.init) ?? path }
        var folder: String { path.split(separator: "/").dropLast().joined(separator: "/") }
    }

    struct Folder {
        /// Empty at the repository's top.
        let path: String
        var files: [File]
    }

    struct Commit {
        /// The short hash; empty for what is not committed.
        let id: String
        let title: String
        /// The message under the title, its wrapped lines joined and its trailers (which name people) left out.
        let message: String
        let date: Date
        let files: [File]
        var main = false
        var open: Bool { id.isEmpty }
        var added: Int { files.reduce(0) { $0 + $1.added } }
        var removed: Int { files.reduce(0) { $0 + $1.removed } }
        var ago: String {
            let seconds = Date().timeIntervalSince(date)
            return open || seconds < 60 ? "now" : seconds < 3600 ? "\(Int(seconds / 60))m" : seconds < 86400 ? "\(Int(seconds / 3600))h"
                : seconds < 604_800 * 2 ? "\(Int(seconds / 86400))d" : "\(Int(seconds / 604_800))w"
        }
        /// The files by folder, each folder once, in the order its first file comes.
        var folders: [Folder] {
            files.reduce(into: []) { folders, file in
                if let index = folders.firstIndex(where: { $0.path == file.folder }) { folders[index].files.append(file) }
                else { folders.append(Folder(path: file.folder, files: [file])) }
            }
        }
    }

    struct Span { var text: String; var color: Int?; var hot = false }
    struct Line { var old: Int?; var new: Int?; var indent: Int; var spans: [Span] }
    enum Row { case line(Line), gap(Int) }

    static let name = Paths.mockups.standardizedFileURL.deletingLastPathComponent().lastPathComponent
    static let branch = git("rev-parse", "--abbrev-ref", "HEAD").trimmed
    /// Where the branch left main.
    static let base = git("rev-parse", "--short", git("merge-base", "HEAD", "origin/main").trimmed).trimmed
    private static let distance = git("rev-list", "--left-right", "--count", "@{upstream}...HEAD").split(whereSeparator: \.isWhitespace).compactMap { Int($0) }
    static var behind: Int { distance.first ?? 0 }
    static var ahead: Int { distance.last ?? 0 }

    /// What is not committed (if anything is), then the newest commits.
    static let history: [Commit] = {
        let log = git("log", "-16", "-M", "--raw", "--numstat", "--format=%x1e%h%x1f%at%x1f%s%x1f%b%x1f").split(separator: "\u{1e}")
        var main = false
        let commits = log.compactMap { record -> Commit? in
            let fields = record.split(separator: "\u{1f}", omittingEmptySubsequences: false).map(String.init)
            guard fields.count >= 5 else { return nil }
            main = main || fields[0] == base
            return Commit(id: fields[0], title: fields[2], message: unwrapped(fields[3]),
                          date: Date(timeIntervalSince1970: Double(fields[1]) ?? 0), files: files(fields[4]), main: main)
        }
        let untracked = git("ls-files", "--others", "--exclude-standard").split(separator: "\n").map { path in
            File(path: String(path), letter: "U", added: contents(String(path)).count, removed: 0)
        }
        let changed = files(git("diff", "HEAD", "-M", "--raw", "--numstat")) + untracked
        return (changed.isEmpty ? [] : [Commit(id: "", title: "Not committed", message: "", date: Date(), files: changed)]) + commits
    }()

    /// Main's name where the branch left it: the remote's where this checkout's own is elsewhere.
    static let trunk = git("rev-parse", "--short", "main").trimmed == base ? "main" : "origin/main"

    /// The branches at each commit, here and on the remote, without the one checked out (the header says it) and main's
    /// own at the commit under its name.
    static let branches: [String: [String]] = {
        git("for-each-ref", "--format=%(objectname) %(refname:short)", "refs/heads", "refs/remotes").split(separator: "\n").reduce(into: [:]) { found, line in
            let parts = line.split(separator: " ").map(String.init)
            guard parts.count == 2, parts[1] != branch, parts[1] != "origin", !parts[1].hasSuffix("/" + branch),
                  let commit = history.first(where: { !$0.id.isEmpty && parts[0].hasPrefix($0.id) }),
                  commit.id != base || !(parts[1] == "main" || parts[1].hasSuffix("/main")) else { return }
            found[commit.id, default: []].append(parts[1])
        }
    }()

    /// The place of the commit whose title holds `words`, else `place`.
    static func index(_ words: String, else place: Int) -> Int {
        history.firstIndex { $0.title.contains(words) } ?? min(place, history.count - 1)
    }

    static func diff(_ commit: Commit, _ file: File) -> [Row] {
        if file.letter == "U" {
            return contents(file.path).enumerated().map { .line(line(nil, $0.offset + 1, $0.element, path: file.path)) }
        }
        let text = commit.open ? git("diff", "HEAD", "-M", "--", file.path) : git("show", "--format=", "-M", commit.id, "--", file.path)
        return rows(text, path: file.path)
    }

    // MARK: Reading

    /// A commit message, a line per paragraph (the blank ones between them go): a line joins the one before it unless it starts a list item, or that one ended
    /// early on a full stop.
    private static func unwrapped(_ body: String) -> String {
        var lines: [String] = []
        for raw in body.trimmed.components(separatedBy: "\n") {
            let line = raw.trimmed
            if line.range(of: #"^[A-Za-z][A-Za-z-]*-[Bb]y: "#, options: .regularExpression) != nil { continue }
            if line.isEmpty { if lines.last?.isEmpty == false { lines.append("") }; continue }
            guard let last = lines.last, !last.isEmpty, !line.hasPrefix("- "), !(last.hasSuffix(".") && last.count < 90) else { lines.append(line); continue }
            lines[lines.count - 1] = last + " " + line
        }
        return lines.filter { !$0.isEmpty }.joined(separator: "\n")
    }

    private static func git(_ arguments: String...) -> String {
        let process = Process(), pipe = Pipe()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.arguments = ["--no-optional-locks", "-c", "core.quotePath=false", "-c", "color.ui=false", "-C", Paths.mockups.deletingLastPathComponent().path] + arguments
        process.standardOutput = pipe
        process.standardError = FileHandle.nullDevice
        // Not `waitUntilExit`: it runs the run loop, and a screen that reads git while it is laid out would be laid out again.
        let exited = DispatchSemaphore(value: 0)
        process.terminationHandler = { _ in exited.signal() }
        guard (try? process.run()) != nil else { return "" }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        exited.wait()
        return String(decoding: data, as: UTF8.self)
    }

    private static func contents(_ path: String) -> [String] {
        let url = Paths.mockups.deletingLastPathComponent().appendingPathComponent(path)
        guard let text = try? String(contentsOf: url, encoding: .utf8) else { return [] }
        return text.split(separator: "\n", omittingEmptySubsequences: false).dropLast().map(String.init)
    }

    /// `--raw --numstat`: the letters by path, then the counts. A rename goes by its new path.
    private static func files(_ text: String) -> [File] {
        var letters: [String: String] = [:]
        var files: [File] = []
        for line in text.split(separator: "\n") {
            let parts = line.split(separator: "\t").map(String.init)
            if line.hasPrefix(":") {
                if let path = parts.last, let status = parts.first?.split(separator: " ").last?.first { letters[path] = String(status) }
            } else if parts.count == 3 {
                let path = parts[2].replacingOccurrences(of: #"\{.* => (.*)\}"#, with: "$1", options: .regularExpression)
                    .replacingOccurrences(of: "//", with: "/").components(separatedBy: " => ").last ?? parts[2]
                files.append(File(path: path, letter: letters[path] ?? "M", added: Int(parts[0]) ?? 0, removed: Int(parts[1]) ?? 0))
            }
        }
        return files
    }

    private static func rows(_ text: String, path: String) -> [Row] {
        var rows: [Row] = [], old = 1, new = 1, inHunk = false
        var removed: [(Int, String)] = [], added: [(Int, String)] = []
        func flush() {
            // As many lines out as in: each faces the one it became, and what differs between them is marked.
            let paired = removed.count == added.count
            for (index, item) in removed.enumerated() { rows.append(.line(line(item.0, nil, item.1, path: path, against: paired ? added[index].1 : nil))) }
            for (index, item) in added.enumerated() { rows.append(.line(line(nil, item.0, item.1, path: path, against: paired ? removed[index].1 : nil))) }
            removed = []; added = []
        }
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            if raw.hasPrefix("@@") {
                flush()
                let numbers = raw.split(separator: " ").dropFirst().prefix(2).compactMap { Int($0.dropFirst().split(separator: ",")[0]) }
                guard numbers.count == 2 else { continue }
                if inHunk, numbers[0] > old { rows.append(.gap(numbers[0] - old)) }
                old = numbers[0]; new = numbers[1]; inHunk = true
            } else if inHunk {
                let body = String(raw.dropFirst())
                switch raw.first {
                case "-": removed.append((old, body)); old += 1
                case "+": added.append((new, body)); new += 1
                case " ": flush(); rows.append(.line(line(old, new, body, path: path))); old += 1; new += 1
                default: break
                }
            }
        }
        flush()
        return rows
    }

    // MARK: Colouring

    private static let keywords: Set<String> = [
        "actor", "as", "async", "await", "break", "case", "catch", "const", "continue", "default", "defer", "else", "enum", "extension", "false",
        "fn", "for", "func", "guard", "if", "impl", "import", "in", "init", "let", "loop", "match", "mod", "mut", "nil", "None", "private", "pub",
        "ref", "return", "self", "Self", "some", "Some", "static", "struct", "super", "switch", "throw", "throws", "true", "try", "use", "var",
        "where", "while", "def", "from", "not", "and", "or", "elif", "with",
    ]
    private static let token = try! NSRegularExpression(pattern: #"(//.*$|^\s*#\s.*$)|("(?:\\.|[^"\\])*")|(\b\d[\d_]*(?:\.\d+)?\b)|([A-Za-z_]\w*)(\()?"#)

    private static func line(_ old: Int?, _ new: Int?, _ text: String, path: String, against other: String? = nil) -> Line {
        let indent = text.prefix { $0 == " " }.count
        let body = String(text.dropFirst(indent)), string = body as NSString
        var colors = [Int?](repeating: nil, count: string.length)
        if ["swift", "rs", "py", "json"].contains((path as NSString).pathExtension) {
            token.enumerateMatches(in: body, range: NSRange(location: 0, length: string.length)) { match, _, _ in
                guard let match else { return }
                func paint(_ group: Int, _ color: Int) {
                    let range = match.range(at: group)
                    if range.location != NSNotFound { for index in range.lowerBound..<range.upperBound { colors[index] = color } }
                }
                paint(1, 8); paint(2, 2); paint(3, 3)
                let word = match.range(at: 4)
                guard word.location != NSNotFound else { return }
                let name = string.substring(with: word)
                if keywords.contains(name) { paint(4, 5) }
                else if name.first?.isUppercase == true || match.range(at: 5).location != NSNotFound { paint(4, 4) }
            }
        }
        let hot = other.flatMap { changed(body, from: String($0.drop { $0 == " " })) }
        var spans: [Span] = []
        for index in 0..<string.length {
            let isHot = hot?.contains(index) ?? false
            let unit = string.substring(with: NSRange(location: index, length: 1))
            if let last = spans.last, last.color == colors[index], last.hot == isHot { spans[spans.count - 1].text += unit }
            else { spans.append(Span(text: unit, color: colors[index], hot: isHot)) }
        }
        return Line(old: old, new: new, indent: indent, spans: spans)
    }

    /// The part of `text` between what it starts and ends with in common with `other`, widened to whole words; nil when
    /// the lines have too little in common to be one line changed.
    private static func changed(_ text: String, from other: String) -> Range<Int>? {
        let a = Array(text.utf16), b = Array(other.utf16), shorter = min(a.count, b.count)
        var head = 0, tail = 0
        while head < shorter, a[head] == b[head] { head += 1 }
        while tail < shorter - head, a[a.count - 1 - tail] == b[b.count - 1 - tail] { tail += 1 }
        guard head + tail > max(a.count, b.count) * 2 / 5 else { return nil }
        func word(_ unit: UInt16) -> Bool { (48...57).contains(unit) || (65...90).contains(unit) || (97...122).contains(unit) || unit == 95 }
        var start = head, end = a.count - tail
        while start > 0, start < a.count, word(a[start - 1]), word(a[start]) { start -= 1 }
        while end > start, end < a.count, word(a[end - 1]), word(a[end]) { end += 1 }
        return start < end ? start..<end : nil
    }
}

private extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}
