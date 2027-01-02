import Foundation

// What Commits shows of a log beyond its rows: the branch's own commits apart
// from main's and from each release's, a commit's size, its files by folder and its message as paragraphs.

/// A commit's files and the lines it adds and removes, which its bar in a history stands for.
public struct GitCommitSize: Hashable, Sendable {
    public var files: Int
    public var additions: Int
    public var deletions: Int

    public init(files: Int, additions: Int, deletions: Int) {
        self.files = files
        self.additions = additions
        self.deletions = deletions
    }

    /// A list of changes' size, a path changed in two areas being one file.
    public init(_ changes: [GitChange]) {
        self.init(files: Set(changes.map(\.path)).count, additions: changes.reduce(0) { $0 + ($1.additions ?? 0) },
                  deletions: changes.reduce(0) { $0 + ($1.deletions ?? 0) })
    }

    public var lines: Int { additions + deletions }

    /// From this many lines on a commit's dot is at its widest, and a file's bar at its longest.
    public static let fullDot = 10_000.0, fullBar = 200.0

    /// How far between the smallest and the widest its dot is: the square root of its lines, so that small ones differ.
    public var share: Double { min(1, (Double(lines) / Self.fullDot).squareRoot()) }

    /// How much of its dot what was removed takes; a sliver too thin to see takes none.
    public var removedShare: Double {
        let share = lines == 0 ? 0 : Double(deletions) / Double(lines)
        return share < 0.02 ? 0 : share
    }

    /// How much of its full length the bar of a file with this many lines takes.
    public static func bar(_ lines: Int) -> Double { lines <= 0 ? 0 : min(1, (Double(lines) / fullBar).squareRoot()) }
}

/// A branch's log in sections: the branch's own commits, main's under its name, and in either the commits each tag was the
/// first to hold under the tag's.
public struct GitHistory: Hashable, Sendable {
    /// What stands over a section: main's name where its commits begin, and the tags of the section's newest commit. Both
    /// where main's newest is tagged.
    public struct Heading: Hashable, Sendable {
        public var trunk: String?
        public var tags: [String]

        public init(trunk: String? = nil, tags: [String] = []) {
            self.trunk = trunk
            self.tags = tags
        }
    }

    public struct Section: Hashable, Sendable {
        /// Nil over the newest commits, which nothing names.
        public var heading: Heading?
        /// Main's commits, not the branch's own.
        public var trunk: Bool
        public var commits: [GitCommit]

        public init(heading: Heading? = nil, trunk: Bool = false, commits: [GitCommit]) {
            self.heading = heading
            self.trunk = trunk
            self.commits = commits
        }
    }

    public var sections: [Section]
    /// Every section's commits, in their order.
    public var commits: [GitCommit] { sections.flatMap(\.commits) }
    /// Main's name; nil while the log is not split at it.
    public var trunkName: String? { sections.lazy.compactMap(\.heading?.trunk).first }

    public init(sections: [Section] = []) { self.sections = sections }

    /// A log as one list (a search's, every branch's).
    public init(list commits: [GitCommit]) { sections = commits.isEmpty ? [] : [Section(commits: commits)] }

    /// The repository's main branch: its name, the commits it stands at here and on its remote, and whether `shown`
    /// (the full name of the branch the log is of; nil, the checked-out one) is that branch itself.
    public static func trunk(_ refs: [GitRefRecord], shown: String? = nil) -> (name: String, tips: [String], itself: Bool)? {
        for name in ["main", "master"] {
            let local = refs.first { $0.refname == "refs/heads/" + name }
            // origin's, else another remote's of a clone without one.
            let remote = refs.first { $0.refname == "refs/remotes/origin/" + name }
                ?? refs.first { $0.refname.hasPrefix("refs/remotes/") && $0.refname.split(separator: "/").dropFirst(3).joined(separator: "/") == name }
            let found = [remote, local].compactMap { $0 }
            guard !found.isEmpty else { continue }
            var tips: [String] = []
            for ref in found where !tips.contains(ref.hash) { tips.append(ref.hash) }
            let branch = shown ?? refs.first { $0.head }?.refname
            return (name, tips, found.contains { $0.refname == branch })
        }
        return nil
    }

    /// `commits` (a whole branch's log, newest first, with its refs) in sections. `trunk`: main's name and tips, nil for
    /// main's own log or a repository without one; `known`: commits of main read apart, for a main whose tips have moved
    /// past what this log holds. Each section keeps the log's order, and no commit comes before its children: nothing of
    /// main, or of a tag, descends from a commit that is not.
    public static func split(_ commits: [GitCommit], trunk: (name: String, tips: [String])?, known: Set<String> = []) -> GitHistory {
        let parents = Dictionary(commits.map { ($0.hash, $0.parents) }, uniquingKeysWith: { first, _ in first })
        guard let trunk else { return GitHistory(sections: tagged(commits, parents, trunk: nil)) }
        var reached: Set<String> = []
        reach(from: commits.lazy.map(\.hash).filter { known.contains($0) } + trunk.tips, parents) { reached.insert($0).inserted }
        return GitHistory(sections: tagged(commits.filter { !reached.contains($0.hash) }, parents, trunk: nil)
                          + tagged(commits.filter { reached.contains($0.hash) }, parents, trunk: trunk.name))
    }

    /// A row of the history, in its order.
    public enum Row: Identifiable, Hashable, Sendable {
        /// What is not committed.
        case uncommitted
        /// `release`: it was made for the tag its section is under, and its own row stands for it.
        /// `under`: the trunk whose name stands right over it, so that its row need not say it again.
        case commit(GitCommit, trunk: Bool, release: Bool = false, under: String? = nil)
        /// Over main's commits and over each tag's: nothing but room where a release commit under it says the tag. Named by
        /// the commit under it.
        case heading(Heading, trunk: Bool, first: String)

        public var id: String {
            switch self {
            case .uncommitted: GitHistory.uncommitted
            case .commit(let commit, _, _, _): commit.hash
            case .heading(_, _, let first): "heading:" + first
            }
        }
    }

    /// The uncommitted changes' row: never a hash, which is hexadecimal.
    public static let uncommitted = "uncommitted"

    /// The uncommitted changes, where there are any, then each section's commits under its heading.
    public func rows(uncommitted: Bool) -> [Row] {
        var rows: [Row] = uncommitted ? [.uncommitted] : []
        for section in sections {
            guard let first = section.commits.first else { continue }
            var release = false
            if var heading = section.heading {
                // Only the remote's main is here: this machine's own is behind it, or there is none.
                if let trunk = heading.trunk, !first.refs.contains(where: { $0.kind == .branch && $0.name == trunk }),
                   let remote = first.refs.first(where: { $0.kind == .remote && $0.name.hasSuffix("/" + trunk) }) { heading.trunk = remote.name }
                release = !heading.tags.isEmpty && Self.isRelease(first)
                if release { heading.tags = [] }
                rows.append(.heading(heading, trunk: section.trunk, first: first.hash))
            }
            rows.append(.commit(first, trunk: section.trunk, release: release, under: section.heading?.trunk))
            rows += section.commits.dropFirst().map { .commit($0, trunk: section.trunk) }
        }
        return rows
    }

    /// A commit's branches and tags that nothing else says. In a log in `sections` a tag stands over its row, as main's
    /// name does over the row it starts at (`under`); with `own`, the checked-out branch's, its name is over the list (here
    /// and on the remote where both are at one commit). Another branch's history, a search or the tagged commits are told
    /// apart by theirs.
    public static func unsaid(_ refs: [GitRef], under: String?, sections: Bool, own: Bool) -> [GitRef] {
        let said = [sections && own ? refs.first { $0.current }?.name : nil, under].compactMap { $0 }
        return refs.filter { ref in
            if ref.kind == .tag { return !sections }
            return !said.contains { ref.name == $0 || (ref.kind == .remote && ref.name.hasSuffix("/" + $0)) }
        }
    }

    /// A commit made for its tags alone, its title saying no more than they do: "0.1.8", "v0.1.8" or "Release 0.1.8."
    /// under the tag 0.1.8. Its own row can stand for them.
    public static func isRelease(_ commit: GitCommit) -> Bool {
        let tags = commit.refs.filter { $0.kind == .tag }
        let title = version(commit.subject)
        return !title.isEmpty && !tags.isEmpty && tags.allSatisfy { version($0.name) == title }
    }

    /// A tag or title without the words around its version.
    private static func version(_ text: String) -> String {
        let around: Set<String> = ["", "release", "version", "tag", "bump", "to", "chore", "chore(release"]
        let marks = CharacterSet(charactersIn: ".,!()[]\"'`")
        let words = text.lowercased().split { $0.isWhitespace || $0 == ":" }.map { $0.trimmingCharacters(in: marks) }
            .filter { !around.contains($0) }
        guard words.count == 1, var word = words.first else { return words.joined(separator: " ") }
        for prefix in ["release-", "release/"] where word.hasPrefix(prefix) { word.removeFirst(prefix.count) }
        if word.hasPrefix("v"), word.dropFirst().first?.isNumber == true { word.removeFirst() }
        return word
    }

    /// Follows parents through the log from `hashes`, as long as `take` takes a commit.
    private static func reach(from hashes: [String], _ parents: [String: [String]], _ take: (String) -> Bool) {
        var queue = hashes
        while let hash = queue.popLast() {
            guard let next = parents[hash], take(hash) else { continue }
            queue += next
        }
    }

    /// One side's commits by the first tag that held each: the oldest tag takes all it reaches, the next what is left.
    private static func tagged(_ commits: [GitCommit], _ parents: [String: [String]], trunk: String?) -> [Section] {
        guard !commits.isEmpty else { return [] }
        let tags = commits.filter { $0.refs.contains { $0.kind == .tag } }
        var holder: [String: String] = [:]
        for tag in tags.reversed() {
            reach(from: [tag.hash], parents) { hash in
                guard holder[hash] == nil else { return false }
                holder[hash] = tag.hash
                return true
            }
        }
        let held = Dictionary(grouping: commits) { holder[$0.hash] ?? "" }
        var sections: [Section] = []
        if let free = held[""] { sections.append(Section(heading: trunk.map { Heading(trunk: $0) }, trunk: trunk != nil, commits: free)) }
        for tag in tags {
            guard let own = held[tag.hash] else { continue }
            let names = tag.refs.filter { $0.kind == .tag }.map(\.name)
            sections.append(Section(heading: Heading(trunk: sections.isEmpty ? trunk : nil, tags: names), trunk: trunk != nil, commits: own))
        }
        return sections
    }
}

extension GitPerson {
    /// "Sam Example" → "SE": the first letters of the first and last words; one word gives one letter.
    public static func initials(_ name: String) -> String {
        let words = name.split(whereSeparator: { $0.isWhitespace }).compactMap { $0.first(where: \.isLetter) }
        guard let first = words.first else { return name.first.map { String($0).uppercased() } ?? "" }
        return (words.count > 1 ? String(first) + String(words[words.count - 1]) : String(first)).uppercased()
    }
}

/// A folder's changed files.
public struct GitFolder: Hashable, Sendable, Identifiable {
    /// Repository-relative; empty at its top.
    public var path: String
    public var files: [GitChange]
    public var id: String { path }

    public init(path: String, files: [GitChange]) {
        self.path = path
        self.files = files
    }

    /// Each folder once, in the order its first file comes; its files in theirs.
    public static func folders(_ files: [GitChange]) -> [GitFolder] {
        var folders: [GitFolder] = []
        var places: [String: Int] = [:]
        for file in files {
            // An untracked folder git lists whole keeps its slash: it is an entry of the folder it is in.
            let path = file.path.hasSuffix("/") ? (String(file.path.dropLast()) as NSString).deletingLastPathComponent : file.folder
            if let place = places[path] { folders[place].files.append(file) } else {
                places[path] = folders.count
                folders.append(GitFolder(path: path, files: [file]))
            }
        }
        return folders
    }

    /// The rows it takes in a list: its files, under its own where they are more than one.
    public var rows: Int { files.count + (files.count > 1 ? 1 : 0) }

    /// The folders in up to `count` columns read top to bottom, each about as long as the others and none of fewer than
    /// `least` rows but the last. Every column starts with a folder's name, which stands over its files even where it has
    /// one: a folder stays whole unless it is longer than a column, and then goes on in the next under its name again.
    public static func columns(_ folders: [GitFolder], count: Int, least: Int = 6) -> [[GitFolder]] {
        let total = folders.reduce(0) { $0 + $1.files.count + 1 }, count = max(1, min(count, (total + least - 1) / least))
        let height = (total + count - 1) / count
        var columns: [[GitFolder]] = [[]], used = 0
        for folder in folders {
            var rest = folder
            while true {
                let rows = rest.files.count + 1, left = height - used
                // Over the end by less than it would leave empty is nearer.
                if columns.count == count || rows <= left || (rows <= height && rows - left <= left) {
                    columns[columns.count - 1].append(rest)
                    used += rows
                    break
                }
                // Its name and two files at least on either side.
                let here = min(left - 1, rest.files.count - 2)
                if rows > height, here >= 2 {
                    columns[columns.count - 1].append(GitFolder(path: rest.path, files: Array(rest.files.prefix(here))))
                    rest.files.removeFirst(here)
                } else if used == 0 {
                    columns[columns.count - 1].append(rest)
                    used = rows
                    break
                }
                columns.append([])
                used = 0
            }
        }
        return columns.filter { !$0.isEmpty }
    }
}

public enum GitMessage {
    /// A commit's body with its hard-wrapped lines joined, so it wraps to the view instead: a line continues the one
    /// before it when that one ran to about git's width. Lists, quotes, indented text and trailers keep their lines, and
    /// so do the blank ones between paragraphs.
    public static func unwrapped(_ body: String) -> String {
        var lines: [String] = []
        var continues = false
        for raw in body.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(raw.drop { $0 == " " }), own = raw.hasPrefix("    ") || raw.hasPrefix("\t") || starts(line)
            if continues, !own, !line.isEmpty { lines[lines.count - 1] += " " + line } else { lines.append(own ? String(raw) : line) }
            // An item's own lines go on under it; a trailer or a table never does.
            continues = raw.count >= 50 && !raw.hasPrefix("    ") && !raw.hasPrefix("\t") && !raw.hasPrefix("|") && !trailer(line)
        }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// A line that begins something of its own: a list item, a quote, a heading, a table row, a trailer.
    private static func starts(_ line: String) -> Bool {
        if ["- ", "* ", "+ ", "> ", "#", "|"].contains(where: line.hasPrefix) || trailer(line) { return true }
        let digits = line.prefix { $0.isASCII && $0.isNumber }
        return !digits.isEmpty && digits.count < 4 && (line.dropFirst(digits.count).hasPrefix(". ") || line.dropFirst(digits.count).hasPrefix(") "))
    }

    /// "Signed-off-by: …", "Change-Id: …": words joined by hyphens, then a colon.
    private static func trailer(_ line: String) -> Bool {
        guard let colon = line.range(of: ": ") else { return false }
        let key = line[..<colon.lowerBound]
        return key.contains("-") && key.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
    }
}
