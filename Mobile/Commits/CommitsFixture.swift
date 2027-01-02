#if DEBUG
import DispatchCore
import DispatchWire
import Foundation

/// A repository answered in process, as the host's git part would answer it (Debug: the Spaces sample's Commits mode, H3
/// and C2, and the tests): its commits, refs, HEAD and whether the work tree has changes. It answers the same keys the
/// queries read (`GitLink`, `Api.GitItem`) with what the part sends for them, so the sample runs the real queries
/// (0.1.9 Mobile/Commits/CommitsFixture.swift, which printed `files.git`'s output; our helper's git part takes keys).
final class CommitsFixture: GitSource, @unchecked Sendable {
    struct File: Sendable {
        var path: String
        var oldPath: String? = nil
        /// A, M, D, R.
        var letter: String
        var additions: Int
        var deletions: Int
        /// The file's diff lines after the hunk header (`+`, `-`, ` `); the whole file as the commit left it is its
        /// context and additions.
        var lines: [String] = []
    }

    struct Commit: Sendable {
        var hash: String
        var parents: [String]
        var author: String
        var email: String
        var date: Date
        var subject: String
        var body = ""
        var signature: GitSignatureKind? = nil
        var files: [File] = []
    }

    struct Ref: Sendable {
        var name: String
        var hash: String
        var head = false
    }

    let commits: [Commit]
    let refs: [Ref]
    let head: String?
    var dirty: Bool
    /// The verdict a signature check gives (an allowed SSH signer by default).
    var verdict = Api.GitSignatureCheck(verdict: Api.GitVerdict(rawValue: 0), kind: Api.GitSignatureKind(rawValue: 1), signer: "alex@example.com",
                                        key: "SHA256:Q2xhdWRlIGZpeHR1cmUga2V5IGZvciB0ZXN0cw")
    /// A key (`Self.name`: status, branches, count, page, commit, file, source, signature) fails with that message (or
    /// throws a helper failure with the code after `throw:`).
    var failures: [String: String] = [:]

    private let lock = NSLock()
    private var asked: [Api.GitItem] = []
    /// Keys (by name) that wait for `release`.
    private var holds: Set<String> = []
    private var waiting: [String: [CheckedContinuation<Void, Never>]] = [:]

    init(commits: [Commit], refs: [Ref], head: String?, dirty: Bool = true) {
        self.commits = commits
        self.refs = refs
        self.head = head
        self.dirty = dirty
    }

    // GitSource: no host behind it; `reading` answers the git part's keys.
    var route: UInt64? { 0 }
    var hostLabel: String? { nil }
    func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
        -> (data: Data, revision: FileRevision) {
        throw HelperFailure(code: "unsupported", message: "The sample repository has no files to read.")
    }

    /// What `GitQueries` reads through (`GitLink.Read`).
    var reading: GitLink.Read { { [self] _, _, item in try await answer(item) } }

    /// Every key read so far.
    var calls: [Api.GitItem] { lock.withLock { asked } }

    /// `key` (`status`, `page`…) waits for `release` from now on.
    func hold(_ key: String) { lock.withLock { _ = holds.insert(key) } }

    /// Lets the held `key` answer, now and later.
    func release(_ key: String) {
        let resumed = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            holds.remove(key)
            return waiting.removeValue(forKey: key) ?? []
        }
        for continuation in resumed { continuation.resume() }
    }

    static func name(_ item: Api.GitItem) -> String {
        switch item {
        case .repository: "repository"
        case .status: "status"
        case .branches: "branches"
        case .count: "count"
        case .page: "page"
        case .commit: "commit"
        case .file: "file"
        case .source: "source"
        case .change: "change"
        case .signature: "signature"
        case .branch: "branch"
        case .sizes: "sizes"
        case .unknown: "unknown"
        }
    }

    private func answer(_ item: Api.GitItem) async throws -> Api.GitState? {
        lock.withLock { asked.append(item) }
        let key = Self.name(item)
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let held = lock.withLock { () -> Bool in
                guard holds.contains(key) else { return false }
                waiting[key, default: []].append(continuation)
                return true
            }
            if !held { continuation.resume() }
        }
        if let message = failures[key] {
            if message.hasPrefix("throw:") { throw HelperFailure(code: String(message.dropFirst(6)), message: "") }
            throw GitError.failed(message)
        }
        switch item {
        case .repository: return .repository(.init(root: Array("/".utf8)))
        case .status:
            let branch = refs.first { $0.head }.map { String($0.name.dropFirst("refs/heads/".count)) }
            let changes = dirty ? [Api.GitChange(path: "docs/theming.md", kind: .init(rawValue: 6), area: .init(rawValue: 2))] : []
            return .status(.init(branch: branch, head: head, changes: changes))
        case .branches:
            return .branches(.init(refs: refs.map { Api.GitRefRecord(refname: $0.name, hash: $0.hash, head: $0.head, reference: reference($0)) }, head: head))
        case .count(let history):
            return .count(.init(count: UInt32(listed(history).count)))
        case .page(let page):
            // Pages count from the oldest (`GitLink.page` each); each lists its commits newest first.
            let all = listed(page.history), index = Int(page.index), size = GitLink.page
            let upper = all.count - index * size, lower = max(0, all.count - (index + 1) * size)
            guard upper > 0 else { return nil }
            return .page(.init(commits: all[lower..<upper].map(record)))
        case .commit(let key):
            guard let commit = commit(key.hash) else { throw GitError.failed("fatal: bad object \(key.hash)") }
            return .commit(.init(commit: record(commit), files: commit.files.map(change)))
        case .file(let key):
            guard let file = file(key) else { return nil }
            return .diff(.init(path: file.path, oldPath: file.oldPath, text: patch(file)))
        case .source(let key):
            // The file as the commit left it: its context and additions.
            guard let file = file(key) else { return nil }
            return .source(.init(text: file.lines.filter { !$0.hasPrefix("-") }.map { String($0.dropFirst()) + "\n" }.joined()))
        case .signature(let key):
            guard let commit = commit(key.hash) else { return nil }
            return .signature(commit.signature == nil ? Api.GitSignatureCheck(verdict: Api.GitVerdict(rawValue: 6)) : verdict)
        case .sizes(let key):
            return .sizes(.init(commits: key.hashes.compactMap(commit).map { commit in
                Api.GitCommitSize(hash: commit.hash, files: UInt32(commit.files.count),
                                  additions: UInt64(commit.files.reduce(0) { $0 + $1.additions }),
                                  deletions: UInt64(commit.files.reduce(0) { $0 + $1.deletions }))
            }))
        case .change, .branch, .unknown: return nil
        }
    }

    private func commit(_ hash: String) -> Commit? { commits.first { $0.hash.hasPrefix(hash) } }

    private func file(_ key: Api.GitCommitFile) -> File? {
        commit(key.commit.hash)?.files.first { $0.path == key.paths.path }
    }

    /// The commits a history lists: reachable from the tip (or HEAD) for a branch, all with `all`, newest first, matched.
    private func listed(_ history: Api.GitHistory) -> [Commit] {
        var listed: [Commit]
        if history.all {
            listed = commits
        } else {
            var reachable: Set<String> = []
            var queue = [history.tip.flatMap(commit)?.hash ?? head].compactMap { $0 }
            while let next = queue.popLast() {
                guard reachable.insert(next).inserted, let commit = commit(next) else { continue }
                queue += commit.parents
            }
            listed = commits.filter { reachable.contains($0.hash) }
        }
        listed.sort { $0.date > $1.date }
        switch history.filter {
        case .message(let match): listed = listed.filter { ($0.subject + "\n" + $0.body).localizedCaseInsensitiveContains(match.text) }
        case .author(let match): listed = listed.filter { ($0.author + " <" + $0.email + ">").localizedCaseInsensitiveContains(match.text) }
        case .everything, .unknown: break
        }
        if history.tagged {
            let tagged = Set(refs.filter { $0.name.hasPrefix("refs/tags/") }.map(\.hash))
            listed = listed.filter { tagged.contains($0.hash) }
        }
        return listed
    }

    private func reference(_ ref: Ref) -> Api.GitRef? {
        if ref.name.hasPrefix("refs/heads/") { return Api.GitRef(name: String(ref.name.dropFirst(11)), kind: .init(rawValue: 1), current: ref.head) }
        if ref.name.hasPrefix("refs/tags/") { return Api.GitRef(name: String(ref.name.dropFirst(10)), kind: .init(rawValue: 3)) }
        if ref.name.hasPrefix("refs/remotes/") {
            let name = String(ref.name.dropFirst("refs/remotes/".count))
            return name.hasSuffix("/HEAD") ? nil : Api.GitRef(name: name, kind: .init(rawValue: 2))
        }
        return nil
    }

    /// The commit's refs as the log decorates it: HEAD's branch current, then branches, remotes, tags.
    private func decorations(_ commit: Commit) -> [Api.GitRef] {
        refs.filter { $0.hash == commit.hash }.compactMap(reference)
    }

    private func record(_ commit: Commit) -> Api.GitLogCommit {
        Api.GitLogCommit(hash: commit.hash, parents: commit.parents, subject: commit.subject, body: commit.body, author: commit.author,
                         email: commit.email, date: Int64(commit.date.timeIntervalSince1970), refs: decorations(commit),
                         signature: commit.signature.flatMap { kind -> Api.GitSignatureKind? in
                             switch kind {
                             case .gpg: Api.GitSignatureKind(rawValue: 0)
                             case .ssh: Api.GitSignatureKind(rawValue: 1)
                             case .x509: Api.GitSignatureKind(rawValue: 2)
                             }
                         },
                         zone: "+0000")
    }

    /// A, D, M, R as the part's change kinds (GitLink.change), with the commit's counts.
    private func change(_ file: File) -> Api.GitChange {
        let kind: UInt16 = switch file.letter { case "A": 1; case "D": 2; case "R": 3; default: 0 }
        return Api.GitChange(path: file.path, oldPath: file.oldPath, kind: .init(rawValue: kind), area: .init(rawValue: 0),
                             additions: UInt32(file.additions), deletions: UInt32(file.deletions), representable: true)
    }

    private func patch(_ file: File) -> String {
        let old = file.oldPath ?? file.path
        var text = "diff --git a/\(old) b/\(file.path)\n"
        if file.letter == "A" { text += "new file mode 100644\n" }
        if file.letter == "D" { text += "deleted file mode 100644\n" }
        text += "index 1f2e3d4..5a6b7c8 100644\n"
        text += "--- \(file.letter == "A" ? "/dev/null" : "a/" + old)\n+++ \(file.letter == "D" ? "/dev/null" : "b/" + file.path)\n"
        let oldCount = file.lines.count { !$0.hasPrefix("+") }, newCount = file.lines.count { !$0.hasPrefix("-") }
        text += "@@ -\(oldCount == 0 ? 0 : 1),\(oldCount) +\(newCount == 0 ? 0 : 1),\(newCount) @@\n"
        return text + file.lines.map { $0 + "\n" }.joined()
    }
}

extension CommitsFixture {
    /// A fictional full hash from a short one.
    static func hash(_ short: String) -> String {
        let fill = "9e0b3d5a7c1f2e4b6d8a0c3e5f7a9b1d2c4e6f8a0b"
        return String((short + fill).prefix(40))
    }

    /// The mockup's repository (H3, C2): `dark-mode` with a merged `router-upgrade`, a tag, signed commits by Alex
    /// Rivera, and uncommitted changes. Ages from `now`.
    static func sample(now: Date = Date()) -> CommitsFixture {
        func ago(_ minutes: Double) -> Date { now.addingTimeInterval(-minutes * 60) }
        let alex = ("Alex Rivera", "alex@example.com"), sam = ("Sam Example", "sam@example.com"),
            priya = ("Priya Example", "priya@example.com")
        func commit(_ short: String, _ parents: [String], _ who: (String, String), _ minutes: Double, _ subject: String,
                    body: String = "", signed: Bool = false, files: [File] = []) -> Commit {
            Commit(hash: hash(short), parents: parents.map(hash), author: who.0, email: who.1, date: ago(minutes),
                   subject: subject, body: body, signature: signed ? .ssh : nil, files: files)
        }
        let day = 24.0 * 60
        let commits = [
            commit("c81a2f4", ["7d04e9b"], alex, 25, "Sidebar theme toggle and unread rows",
                   body: "Moves the theme switch out of Settings into the sidebar footer so it is one tap away.\n\nThe unread state now renders on the row instead of a dot in the link, matching the mobile app.",
                   signed: true, files: sidebarFiles),
            commit("7d04e9b", ["f3e1c02"], alex, 120, "Theme tokens: dark palette and contrast fixes", signed: true,
                   files: [File(path: "src/styles/tokens.css", letter: "M", additions: 88, deletions: 14)]),
            commit("f3e1c02", ["9b7ac11"], alex, 300, "useTheme hook with system preference tracking", signed: true,
                   files: [File(path: "src/theme.ts", letter: "A", additions: 54, deletions: 0)]),
            commit("9b7ac11", ["41f0d9a", "2c9d8e0"], sam, day + 30, "Merge branch 'router-upgrade'",
                   files: [File(path: "src/router.tsx", letter: "M", additions: 231, deletions: 190)]),
            commit("2c9d8e0", ["e5a4b73"], sam, day + 60, "Upgrade react-router to v7",
                   files: [File(path: "src/router.tsx", letter: "M", additions: 231, deletions: 190)]),
            commit("e5a4b73", ["b0c7e26"], sam, 2 * day, "Fix nested route links losing the active class",
                   files: [File(path: "src/components/NavLink.tsx", letter: "M", additions: 9, deletions: 6)]),
            commit("41f0d9a", ["b0c7e26"], alex, 3 * day, "Release 1.4.0", signed: true,
                   files: [File(path: "package.json", letter: "M", additions: 1, deletions: 1)]),
            commit("b0c7e26", ["d7e2f58"], priya, 4 * day, "Docs: deployment notes for the preview environment",
                   files: [File(path: "docs/deploy.md", letter: "A", additions: 37, deletions: 0)]),
            commit("d7e2f58", ["a19c4b3"], alex, 5 * day, "Spaces list: keyboard navigation", signed: true,
                   files: [File(path: "src/components/Spaces.tsx", letter: "M", additions: 73, deletions: 21)]),
            commit("a19c4b3", ["6f8b1d2"], priya, 6 * day, "CI: cache pnpm store between jobs",
                   files: [File(path: ".github/workflows/ci.yml", letter: "M", additions: 14, deletions: 3)]),
            commit("6f8b1d2", ["0e3a7c9"], alex, 8 * day, "Header: collapse search on narrow widths",
                   files: [File(path: "src/components/Header.tsx", letter: "M", additions: 28, deletions: 11)]),
            commit("0e3a7c9", [], alex, 21 * day, "Initial Vite scaffold",
                   files: [File(path: "index.html", letter: "A", additions: 13, deletions: 0)]),
        ]
        let refs = [
            Ref(name: "refs/heads/dark-mode", hash: hash("c81a2f4"), head: true),
            Ref(name: "refs/heads/main", hash: hash("9b7ac11")),
            Ref(name: "refs/remotes/origin/main", hash: hash("9b7ac11")),
            Ref(name: "refs/tags/v1.4.0", hash: hash("41f0d9a")),
        ]
        return CommitsFixture(commits: commits, refs: refs, head: hash("c81a2f4"))
    }

    /// `count` commits in a line on `main`, an hour apart, every `signedEvery`th signed (none for nil; paging tests).
    static func linear(_ count: Int, signedEvery: Int? = 3, now: Date = Date(timeIntervalSince1970: 1_790_000_000)) -> CommitsFixture {
        let hashes = (0..<count).map { String(format: "%040x", $0 + 1) }
        let commits = (0..<count).map { index in
            Commit(hash: hashes[index], parents: index + 1 < count ? [hashes[index + 1]] : [],
                   author: index % 2 == 0 ? "Alex Rivera" : "Sam Example",
                   email: index % 2 == 0 ? "alex@example.com" : "sam@example.com",
                   date: now.addingTimeInterval(Double(-index) * 3600), subject: "Change \(count - index)",
                   signature: signedEvery.map { index % $0 == 0 } == true ? .ssh : nil,
                   files: [File(path: "src/file\(index).ts", letter: "M", additions: 1, deletions: 1, lines: ["-old", "+new"])])
        }
        return CommitsFixture(commits: commits, refs: [Ref(name: "refs/heads/main", hash: hashes[0], head: true)],
                              head: hashes.first, dirty: false)
    }

    /// C2's four files, their diffs as the counts say.
    private static var sidebarFiles: [File] {
        let sidebar = [
            " import { NavLink } from \"react-router\";",
            "-import { useSettings } from \"../settings\";",
            "+import { ThemeToggle } from \"./ThemeToggle\";",
            "+import { useTheme } from \"../theme\";",
            " ",
            " export function Sidebar({ spaces }: SidebarProps) {",
            "-  const { theme } = useSettings();",
            "+  const { theme, setTheme } = useTheme();",
            "   return (",
            "-    <nav className={`sidebar sidebar-${theme}`}>",
            "+    <nav className=\"sidebar\" data-theme={theme}>",
            "       <ul>",
            "         {spaces.map((space) => (",
            "-          <li key={space.id} className={space.unread ? \"unread\" : \"\"}>",
            "-            <NavLink to={space.path} end>",
            "-              {space.unread && <span className=\"dot\" />}",
            "+          <li key={space.id}>",
            "+            <NavLink",
            "+              to={space.path}",
            "+              className={({ isActive }) =>",
            "+                [isActive && \"active\", space.unread && \"unread\"].filter(Boolean).join(\" \")",
            "+              }",
            "+            >",
            "               {space.name}",
            "             </NavLink>",
            "           </li>",
            "         ))}",
            "       </ul>",
            "+      <footer className=\"sidebar-footer\">",
            "+        <ThemeToggle value={theme} onChange={setTheme} />",
            "+      </footer>",
            "     </nav>",
            "   );",
            " }",
        ]
        let toggle = (1...32).map { line -> String in
            let code = [
                "import { Theme } from \"../theme\";", "", "const options: { value: Theme; label: string }[] = [",
                "  { value: \"system\", label: \"System\" },", "  { value: \"light\", label: \"Light\" },",
                "  { value: \"dark\", label: \"Dark\" },", "];", "", "export function ThemeToggle({",
                "  value,", "  onChange,", "}: {", "  value: Theme;", "  onChange: (theme: Theme) => void;", "}) {",
                "  return (", "    <div className=\"theme-toggle\" role=\"radiogroup\" aria-label=\"Theme\">",
                "      {options.map((option) => (", "        <button", "          key={option.value}",
                "          role=\"radio\"", "          aria-checked={value === option.value}",
                "          className={value === option.value ? \"selected\" : \"\"}",
                "          onClick={() => onChange(option.value)}", "        >", "          {option.label}",
                "        </button>", "      ))}", "    </div>", "  );", "}", "",
            ]
            return "+" + code[line - 1]
        }
        let tokens = [
            " :root {", "   --canvas: #f2f2f7;", "-  --ink: #111;", "+  --ink: #1c1c1e;", "+  --row: #ffffff;",
            "+  --accent: #d16ba5;", " }", " ", "-[data-theme=\"dark\"] {", "-  --canvas: #000;",
            "+:root[data-theme=\"dark\"] {", "+  --canvas: #000000;", "+  --ink: #f2f2f7;", "+  --row: #1c1c1e;", " }",
            "+", "+@media (prefers-color-scheme: dark) {",
            "+  :root[data-theme=\"system\"] { --canvas: #000000; --ink: #f2f2f7; --row: #1c1c1e; }",
            "+  .sidebar-footer { border-color: var(--row); }", "+}",
        ]
        let main = [
            " import { createRoot } from \"react-dom/client\";", " import { App } from \"./App\";",
            "+import { applyStoredTheme } from \"./theme\";", "+import \"./styles/tokens.css\";", " ",
            "+applyStoredTheme();", " createRoot(document.getElementById(\"root\")!).render(<App />);",
        ]
        return [
            File(path: "src/components/Sidebar.tsx", letter: "M", additions: 14, deletions: 6, lines: sidebar),
            File(path: "src/components/ThemeToggle.tsx", letter: "A", additions: 32, deletions: 0, lines: toggle),
            File(path: "src/styles/tokens.css", letter: "M", additions: 12, deletions: 3, lines: tokens),
            File(path: "src/main.tsx", letter: "M", additions: 3, deletions: 0, lines: main),
        ]
    }
}
#endif
