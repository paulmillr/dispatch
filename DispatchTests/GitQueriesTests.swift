import Foundation
import XCTest
@testable import DispatchApp

/// The git commands as `files.git` receives them (the exact argument lists the helper allows) and what their answers
/// become, against the in-memory host's scripted git.
final class GitQueriesTests: RecordedCase {
    private let api = "/Users/ivan/src/api"
    private typealias Recorded = GitParsersTests.Recorded

    private func ok(_ output: String, truncated: Bool = false) -> GitOutput { GitOutput(status: 0, output: output, truncated: truncated) }

    func testRepositoryOfAFolder() async throws {
        let source = FakeFilesSource.mockupAPI()
        source.gitAnswers[api + "/src rev-parse --show-toplevel"] = ok(api + "\n")
        let repository = try await GitQueries.repository(of: api + "/src", source: source)
        XCTAssertEqual(repository, GitRepository(root: api))
        XCTAssertEqual(source.gitCalls, [api + "/src rev-parse --show-toplevel"])

        let outside = try await GitQueries.repository(of: "/Users/ivan/docs", source: source)
        XCTAssertNil(outside, "git's \"not a git repository\" is no repository, not an error")
        source.gitAnswers["/Users/ivan/src/api/.git rev-parse --show-toplevel"] =
            GitOutput(status: 128, output: "fatal: this operation must be run in a work tree\n", truncated: false)
        let inside = try await GitQueries.repository(of: api + "/.git", source: source)
        XCTAssertNil(inside)

        // git names the resolved path; the root keeps the spelling of the folder shown.
        source.gitAnswers["/tmp/x/repo/src rev-parse --show-toplevel"] = ok("/private/tmp/x/repo\n"); source.gitAnswers["/tmp/x/repo rev-parse --show-toplevel"] = ok("/private/tmp/x/repo\n")
        let linked = try await GitQueries.repository(of: "/tmp/x/repo/src", source: source)
        XCTAssertEqual(linked?.root, "/tmp/x/repo")

        // A link named otherwise (~/proj → /Volumes/data/api): the highest folder, as spelled, git places in the same
        // repository. Its parent is outside it, or in another one (a dotfiles repository at home).
        source.gitAnswers["/Users/ivan/proj rev-parse --show-toplevel"] = ok("/Volumes/data/api\n")
        source.gitAnswers["/Users/ivan/proj/src rev-parse --show-toplevel"] = ok("/Volumes/data/api\n")
        let before = source.gitCalls.count
        let link = try await GitQueries.repository(of: "/Users/ivan/proj", source: source)
        XCTAssertEqual(link?.root, "/Users/ivan/proj")
        XCTAssertEqual(Array(source.gitCalls.dropFirst(before)), ["/Users/ivan/proj rev-parse --show-toplevel",
                                                                  "/Users/ivan rev-parse --show-toplevel"])
        source.gitAnswers["/Users/ivan rev-parse --show-toplevel"] = ok("/Users/ivan\n")
        let below = try await GitQueries.repository(of: "/Users/ivan/proj/src", source: source)
        XCTAssertEqual(below?.root, "/Users/ivan/proj")

        source.gitAnswers["/srv/shared rev-parse --show-toplevel"] = GitOutput(
            status: 128, output: "fatal: detected dubious ownership in repository at '/srv/shared'\n", truncated: false)
        do {
            _ = try await GitQueries.repository(of: "/srv/shared", source: source)
            XCTFail("A refusal resolved")
        } catch {
            XCTAssertEqual(error, .failed("fatal: detected dubious ownership in repository at '/srv/shared'"), "git's own words")
        }
    }

    func testShownRootFollowsTheFoldersSpelling() {
        XCTAssertEqual(GitQueries.shownRoot("/Users/ivan/src/api", for: "/Users/ivan/src/api/src/lib"), "/Users/ivan/src/api")
        XCTAssertEqual(GitQueries.shownRoot("/private/var/folders/t/repo", for: "/var/folders/t/repo/a"), "/var/folders/t/repo")
        XCTAssertNil(GitQueries.shownRoot("/Volumes/data/api", for: "/Users/ivan/work"),
                     "No ancestor with the repository's name: git is asked about the parents (repository(of:))")
    }

    /// The helper's refusals as the git tabs word them: unsupported or not granted is unavailable.
    func testHelperRefusalsAreUnavailable() throws {
        let local = FakeFilesSource.mockupAPI()
        XCTAssertEqual(GitQueries.failure(HelperFailure(code: "unsupported", message: ""), source: local, path: api),
                       .unavailable("This Mac’s helper can’t do this yet"))
        XCTAssertEqual(GitQueries.failure(HelperFailure(code: "permission_denied", message: "git.read"), source: local, path: api),
                       .unavailable("Git isn’t allowed on this Mac’s helper"))
    }

    func testUntrackedFilesReadAsAdditions() async throws {
        let source = FakeFilesSource.mockupAPI()
        source.file(api + "/notes.md", "one\ntwo")
        source.file(api + "/logo.bin", Data([0x89, 0x50, 0x00, 0x01]))
        let queries = GitQueries(source: source, root: api)
        let test = try await queries.diff(GitChange(path: "tests/idempotency.test.ts", kind: .untracked, area: .untracked))
        XCTAssertEqual(test.text, """
            diff --git a/tests/idempotency.test.ts b/tests/idempotency.test.ts
            new file mode 100644
            --- /dev/null
            +++ b/tests/idempotency.test.ts
            @@ -0,0 +1 @@
            +test('idempotent', () => {})

            """)
        XCTAssertEqual(test.newSize, 29)
        XCTAssertTrue(source.calls.contains("read " + api + "/tests/idempotency.test.ts"))
        XCTAssertEqual(source.gitCalls, [], "git has nothing to diff an untracked file against")
        let notes = try await queries.diff(GitChange(path: "notes.md", kind: .untracked, area: .untracked))
        XCTAssertTrue(notes.text.hasSuffix("@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\n"), notes.text)
        let binary = try await queries.diff(GitChange(path: "logo.bin", kind: .untracked, area: .untracked))
        XCTAssertTrue(binary.binary)
        XCTAssertEqual(binary.newSize, 4)
        XCTAssertNil(binary.oldSize)
        do {
            _ = try await queries.diff(GitChange(path: "tests/", kind: .untracked, area: .untracked))
            XCTFail("An untracked folder read as a file")
        } catch {
            guard case .failed = error else { return XCTFail("\(error)") }
        }

        let lines = try await queries.untrackedLines("notes.md", limit: 100)
        XCTAssertEqual(lines.lines, 2)
        XCTAssertFalse(lines.binary)
        XCTAssertEqual(lines.read, 7)
        XCTAssertEqual(lines.size, 7)
        let pixels = try await queries.untrackedLines("logo.bin", limit: 100)
        XCTAssertNil(pixels.lines)
        XCTAssertTrue(pixels.binary)
        let cut = try await queries.untrackedLines("notes.md", limit: 4)
        XCTAssertNil(cut.lines, "Longer than the limit: no count")
        XCTAssertEqual(cut.read, 4)
        XCTAssertEqual(cut.size, 7)

        // A name that arrived as U+FFFD (not UTF-8) is never named back to git or read.
        let reads = source.calls.count
        for change in [GitChange(path: "caf\u{FFFD}.txt", kind: .modified, area: .unstaged),
                       GitChange(path: "caf\u{FFFD}.txt", kind: .untracked, area: .untracked),
                       GitChange(path: "new.txt", oldPath: "caf\u{FFFD}.txt", kind: .renamed, area: .staged)] {
            XCTAssertFalse(change.representable)
            do {
                _ = try await queries.diff(change)
                XCTFail("\(change.path) was diffed")
            } catch {
                XCTAssertEqual(error, .failed(GitChange.unrepresentable))
            }
        }
        XCTAssertEqual(source.calls.count, reads)
        XCTAssertEqual(source.gitCalls, [])
        XCTAssertEqual(GitQueries.lineCount(Data("a\nb\n".utf8)), 2)
        XCTAssertEqual(GitQueries.lineCount(Data()), 0)
    }

    /// The page queries a run made, apart from the raw query each page reads beside it (the signatures), which must
    /// mirror its page: the same range in the raw format.

    /// Only tagged commits: git simplifies the log to what tags decorate (decorated with tags alone), and the pages
    /// leave out the undecorated root git adds, paging on until they hold what was wanted.
    func testTaggedPagesKeepOnlyTheCommitsTagsName() async throws {
        let tip = "8c55745e219a449f587bbd4ad476d0f376670a0d"
        XCTAssertEqual(GitCommands.log(scope: .branch, match: .everything, skip: 0, count: 2, tip: tip, tagged: true),
                       ["log", "-n", "2", "--skip=0", GitCommands.format, "--date=unix",
                        "--simplify-by-decoration", "--decorate-refs=refs/tags", tip])
        XCTAssertEqual(GitCommands.log(scope: .all, match: .author("ivan"), skip: 0, count: 2, tip: nil, tagged: true),
                       ["log", "-n", "2", "--skip=0", GitCommands.format, "--date=unix", "--all",
                        "--simplify-by-decoration", "--decorate-refs=refs/tags",
                        "--author=ivan", "--regexp-ignore-case", "--fixed-strings"])
        XCTAssertFalse(GitCommands.log(scope: .all, match: .everything, skip: 0, count: 2, tip: nil)
            .contains("--simplify-by-decoration"))

        func commit(_ hash: String, _ at: Int, tag: String?) -> GitCommit {
            GitCommit(hash: String(repeating: hash, count: 40), parents: [], subject: hash, body: "", author: "Ivan",
                      email: "ivan@example.com", date: Date(timeIntervalSince1970: TimeInterval(at)),
                      refs: tag.map { [GitRef(name: $0, kind: .tag, current: false)] } ?? [])
        }
        // Git's pages of two: a tag, the root it adds untagged, then another tag.
        let printed = [commit("c", 30, tag: "v2"), commit("b", 20, tag: nil), commit("a", 10, tag: "v1")]
        var pages = GitLogPages(scope: .branch, filter: "", tip: tip, tagged: true)
        var reads: [Int] = []
        try await pages.fill(2, page: 2) { (_, skip, count, _) async throws(GitError) -> GitLogPage in
            reads.append(skip)
            let page = Array(printed.dropFirst(skip).prefix(count))
            return GitLogPage(commits: page, exhausted: page.count < count)
        }
        XCTAssertEqual(pages.commits.map(\.subject), ["c", "a"])
        XCTAssertEqual(reads, [0, 2], "the second page from where git's first ended, the root counted")
        XCTAssertFalse(pages.exhausted, "git filled the page it was asked for")
    }
    func testFilteredPagesMergeByHashNewestFirst() async throws {
        func commit(_ hash: String, _ time: TimeInterval) -> GitCommit {
            GitCommit(hash: hash, parents: [], subject: hash, body: "", author: "a", email: "e", date: Date(timeIntervalSince1970: time), refs: [])
        }
        var pages = GitLogPages(scope: .branch, filter: "  fix ")
        XCTAssertEqual(pages.queries.map(\.match), [.message("fix"), .author("fix")])
        pages.queries[0].commits = [commit("aaaa", 50), commit("bbbb", 40), commit("cccc", 10)]
        pages.queries[0].exhausted = true
        pages.queries[1].commits = [commit("dddd", 45), commit("bbbb", 40), commit("eeee", 20)]
        XCTAssertEqual(pages.commits.map(\.hash), ["aaaa", "dddd", "bbbb", "eeee"],
                       "Merged by date, each commit once, and nothing older than the unfinished query's last page")
        XCTAssertFalse(pages.exhausted)
        pages.queries[1].exhausted = true
        XCTAssertEqual(pages.commits.map(\.hash), ["aaaa", "dddd", "bbbb", "eeee", "cccc"])
        XCTAssertTrue(pages.exhausted)
        XCTAssertEqual(GitLogPages(scope: .all, filter: "").queries.map(\.match), [.everything])
    }

    /// Pages are asked until enough commits came or a page came back short; a page the bound cut is followed by the
    /// rest (the git part pages HEAD's history: GitLink.log).
    func testFillLoadsPagesUntilWantedOrShort() async throws {
        let commits = GitParsers.log(Recorded.log)
        var asked: [[Int]] = []
        var pages = GitLogPages(scope: .branch, filter: "")
        try await pages.fill(3, page: GitLink.page) { (_, skip, count, _) throws(GitError) in
            asked.append([skip, count])
            return skip == 0 ? GitLogPage(commits: [commits[0]], exhausted: false) : GitLogPage(commits: [commits[1]], exhausted: true)
        }
        XCTAssertEqual(pages.commits.count, 2)
        XCTAssertTrue(pages.exhausted, "The second page came back short")
        XCTAssertEqual(asked, [[0, 3], [1, 2]], "A page the bound cut is followed by the rest")
    }

    /// Never more than a page a call (the helper refuses more than 1,000), from the pages' tip; a commit two pages both
    /// hold (a ref moved between them) is kept once.
    func testFillAsksAPageAtATimeFromItsTipAndKeepsEachCommitOnce() async throws {
        let tip = String(format: "%040x", 1)
        func records(_ range: Range<Int>) -> String {
            range.map { index in
                [String(format: "%040x", index + 1), String(format: "%040x", index + 2), "Ivan", "ivan@example.com",
                 String(1_760_000_000 - index), "", "Commit \(index)", ""].joined(separator: "\u{1F}") + "\0\n"
            }.joined()
        }
        // The second page overlaps the first by ten.
        let answers = [0: records(0..<200), 200: records(190..<390), 400: records(390..<590), 600: records(590..<650)]
        var asked: [[String]] = []
        var pages = GitLogPages(scope: .branch, filter: "", tip: tip)
        try await pages.fill(650, page: GitLink.page) { (_, skip, count, from) throws(GitError) in
            asked.append([String(skip), String(count), from ?? ""])
            return GitLogPage(commits: GitParsers.log(answers[skip] ?? ""), exhausted: false)
        }
        XCTAssertEqual(asked, [["0", "200", tip], ["200", "200", tip], ["400", "200", tip], ["600", "60", tip]])
        XCTAssertEqual(pages.commits.count, 650)
        XCTAssertEqual(Set(pages.commits.map(\.hash)).count, 650)
        XCTAssertEqual(pages.queries[0].fetched, 660)
        XCTAssertFalse(pages.exhausted)
    }

}
