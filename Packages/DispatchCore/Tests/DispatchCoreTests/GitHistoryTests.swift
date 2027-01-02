import Foundation
import Testing
@testable import DispatchCore

/// What the history designs make of a log: main's commits and each tag's apart, files by folder, messages unwrapped.
struct GitHistoryTests {
    private func commit(_ hash: String, _ parents: String..., tags: [String] = []) -> GitCommit {
        GitCommit(hash: hash, parents: parents, subject: hash, body: "", author: "Sam Example", email: "sam@example.com",
                  date: Date(timeIntervalSince1970: 0), refs: tags.map { GitRef(name: $0, kind: .tag, current: false) })
    }

    /// "d c | main: b a": each section's heading and commits.
    private func text(_ history: GitHistory) -> [String] {
        history.sections.map { section in
            let heading = section.heading.map { ([$0.trunk].compactMap { $0 } + $0.tags).joined(separator: "+") + ": " } ?? ""
            return heading + section.commits.map(\.hash).joined(separator: " ")
        }
    }

    private func ref(_ name: String, _ hash: String, head: Bool = false) -> GitRefRecord { GitRefRecord(refname: name, hash: hash, head: head) }

    private func change(_ path: String) -> GitChange { GitChange(path: path, kind: .modified, area: .unstaged, additions: 2, deletions: 1) }

    @Test func aBranchSplitsWhereItLeftMain() {
        let log = [commit("d", "c"), commit("c", "b"), commit("b", "a"), commit("a")]
        let history = GitHistory.split(log, trunk: ("main", ["b"]))
        #expect(text(history) == ["d c", "main: b a"])
        #expect(history.sections.map(\.trunk) == [false, true])
        #expect(history.trunkName == "main")
        #expect(history.commits == log)
    }

    /// main went on after the branch left it: its tip is not in this log, but commits read from it are.
    @Test func aMainThatMovedOnIsFoundByItsOwnCommits() {
        let log = [commit("d", "c"), commit("c", "b"), commit("b", "a"), commit("a")]
        #expect(text(GitHistory.split(log, trunk: ("main", ["z"]))) == ["d c b a"], "nothing says what is main's yet")
        // What is older than the commits read is main's too.
        #expect(text(GitHistory.split(log, trunk: ("main", ["z"]), known: ["z", "y", "b"])) == ["d c", "main: b a"])
    }

    /// main merged into the branch: its commits lie between the branch's by date, and come together under its name.
    @Test func mainMergedInComesTogetherAfterTheBranch() {
        let log = [commit("m", "c", "y"), commit("y", "x"), commit("c", "b"), commit("x", "a"), commit("b", "a"), commit("a")]
        #expect(text(GitHistory.split(log, trunk: ("main", ["y"]))) == ["m c b", "main: y x a"])
    }

    @Test func eachTagStandsOverTheCommitsItWasFirstToHold() {
        let log = [commit("f", "e"), commit("e", "d"), commit("d", "c", tags: ["0.1.11"]), commit("c", "b"),
                   commit("b", "a", tags: ["0.1.10", "stable"]), commit("a")]
        #expect(text(GitHistory.split(log, trunk: ("main", ["e"]))) == ["f", "main: e", "0.1.11: d c", "0.1.10+stable: b a"])
        // Main's newest commit tagged: one heading, not two with nothing between.
        #expect(text(GitHistory.split(log, trunk: ("main", ["d"]))) == ["f e", "main+0.1.11: d c", "0.1.10+stable: b a"])
        // Main's own log, and a repository without one.
        #expect(text(GitHistory.split(log, trunk: nil)) == ["f e", "0.1.11: d c", "0.1.10+stable: b a"])
        // A tag on the branch's own commits names them, and leaves main's to main.
        let release = [commit("d", "c"), commit("c", "b", tags: ["0.2.0"]), commit("b", "a"), commit("a")]
        #expect(text(GitHistory.split(release, trunk: ("main", ["b"]))) == ["d", "0.2.0: c", "main: b a"])
    }

    @Test func aReleaseCommitStandsForItsTag() {
        let release = { (subject: String, tags: [String]) -> Bool in
            var made = self.commit("a", tags: tags)
            made.subject = subject
            return GitHistory.isRelease(made)
        }
        #expect(release("0.1.8", ["0.1.8"]))
        #expect(release("v0.1.8", ["0.1.8"]))
        #expect(release("Release 0.1.8", ["v0.1.8"]))
        #expect(release("Release 0.1.8.", ["0.1.8"]), "a full stop says no more")
        #expect(release("chore(release): 0.1.8", ["v0.1.8"]))
        #expect(release("Bump version to 0.1.8", ["release-0.1.8"]))
        #expect(!release("Settings and themes", ["0.1.2"]))
        #expect(!release("0.1.8: fix the sidebar", ["0.1.8"]), "it says more")
        #expect(!release("0.1.8", ["0.1.8", "stable"]), "so does the other tag")
        #expect(!release("0.1.8", []))
        #expect(!release("Release", ["release"]), "no version in either")
    }

    /// A branch merged after a release, its commits older than the release's: they are not the release's.
    @Test func aBranchMergedAfterATagIsNotUnderIt() {
        let log = [commit("m", "r", "y"), commit("r", "a", tags: ["1.0"]), commit("y", "x"), commit("x", "a"), commit("a")]
        #expect(text(GitHistory.split(log, trunk: nil)) == ["m y x", "1.0: r a"])
    }

    @Test func aListHasNoHeadings() {
        #expect(text(GitHistory(list: [commit("b", "a", tags: ["1.0"]), commit("a")])) == ["b a"])
        #expect(GitHistory.split([], trunk: ("main", ["a"])) == GitHistory())
        #expect(GitHistory(list: []).sections.isEmpty)
    }

    @Test func mainIsFoundHereAndOnItsRemote() {
        let refs = [ref("refs/heads/feature/login", "d", head: true), ref("refs/heads/main", "a"), ref("refs/remotes/origin/main", "b")]
        let trunk = GitHistory.trunk(refs)
        #expect(trunk?.name == "main")
        #expect(trunk?.tips == ["b", "a"])
        #expect(trunk?.itself == false)
        #expect(GitHistory.trunk(refs, shown: "refs/heads/main")?.itself == true)
        #expect(GitHistory.trunk(refs, shown: "refs/remotes/origin/main")?.itself == true)
        #expect(GitHistory.trunk([ref("refs/heads/master", "a", head: true)])?.itself == true)
        // A clone whose remote is not called origin; a branch that only ends in the name is not it.
        #expect(GitHistory.trunk([ref("refs/remotes/upstream/main", "c")])?.tips == ["c"])
        #expect(GitHistory.trunk([ref("refs/remotes/origin/fix/main", "c"), ref("refs/heads/develop", "a", head: true)]) == nil)
    }

    @Test func filesGatherUnderTheirFolders() {
        let folders = GitFolder.folders([change("b/two.swift"), change("README.md"), change("a/one.swift"), change("b/three.swift"), change("new/")])
        #expect(folders.map(\.path) == ["b", "", "a"])
        #expect(folders.map { $0.files.map(\.path) } == [["b/two.swift", "b/three.swift"], ["README.md", "new/"], ["a/one.swift"]])
        #expect(GitCommitSize([change("a"), change("a"), change("b")]) == GitCommitSize(files: 2, additions: 6, deletions: 3))
    }

    @Test func wrappedLinesJoinAndWrittenOnesStay() {
        let body = """
            The retry queue kept every event it had ever seen, so a busy
            day filled the disk.

            - Keep a day of them, which is as long as the provider goes on
              trying
            - Say so in the log
            Short.
            Then another.
                let code = "stays as it is written, however long the line of it runs on"
                indented()

            Signed-off-by: Sam Example <sam@example.com> with a line long enough
            Change-Id: 42
            """
        #expect(GitMessage.unwrapped(body) == """
            The retry queue kept every event it had ever seen, so a busy day filled the disk.

            - Keep a day of them, which is as long as the provider goes on trying
            - Say so in the log
            Short.
            Then another.
                let code = "stays as it is written, however long the line of it runs on"
                indented()

            Signed-off-by: Sam Example <sam@example.com> with a line long enough
            Change-Id: 42
            """)
        #expect(GitMessage.unwrapped("") == "")
    }

    @Test func foldersFillColumnsInOrder() {
        func folder(_ path: String, _ count: Int) -> GitFolder {
            GitFolder(path: path, files: (0..<count).map { GitChange(path: "\(path)/\($0).swift", kind: .modified, area: .staged) })
        }
        func shape(_ columns: [[GitFolder]]) -> [[String]] { columns.map { $0.map { "\($0.path) \($0.files.count)" } } }
        // A few files stay in one column.
        #expect(shape(GitFolder.columns([folder("a", 2), folder("b", 1)], count: 3)) == [["a 2", "b 1"]])
        #expect(shape(GitFolder.columns([folder("a", 5), folder("b", 5), folder("c", 5)], count: 3)) == [["a 5"], ["b 5"], ["c 5"]])
        // A folder that fits a column stays whole.
        #expect(shape(GitFolder.columns([folder("a", 2), folder("b", 3), folder("c", 1), folder("d", 2), folder("e", 1), folder("f", 1), folder("g", 2)],
                                        count: 3)) == [["a 2", "b 3"], ["c 1", "d 2", "e 1"], ["f 1", "g 2"]])
        // One long folder goes on in the next columns, and no file is lost.
        let long = [folder("a", 1), folder("b", 40), folder("c", 3)], columns = GitFolder.columns(long, count: 3)
        #expect(columns.count == 3)
        #expect(columns.flatMap { $0 }.flatMap(\.files) == long.flatMap(\.files))
        #expect(GitFolder.columns([], count: 3).isEmpty)
    }

    @Test func thePreviewShowsWhatACommitIsAbout() {
        func file(_ path: String, _ lines: Int?) -> GitChange { GitChange(path: path, kind: .modified, area: .staged, additions: lines, deletions: lines.map { _ in 0 }) }
        let files = [file("App.xcodeproj/project.pbxproj", 900), file("a/one.swift", 3), file("a/two.swift", 40), file("web/yarn.lock", 5_000),
                     file("b/three.swift", 40), file("b/logo.png", nil), file("c/four.swift", 120), file("c/five.swift", 1), file("README.md", 2)]
        #expect(GitFilePreview.order(files).map(\.name) == ["four.swift", "two.swift", "three.swift", "one.swift", "README.md", "five.swift", "logo.png",
                                                           "yarn.lock", "project.pbxproj"])
        #expect(GitFilePreview.listed(files, all: false).first?.name == "four.swift")
        #expect(GitFilePreview.listed(files, all: true).first?.name == "project.pbxproj", "all of them are by folder")
        #expect(GitFilePreview.listed(Array(files.prefix(8)), all: false).first?.name == "project.pbxproj", "a small commit has no preview")
        #expect(["tools.lock.json", "Cargo.lock", "x/app.min.js"].allSatisfy(GitFilePreview.generated))
        #expect(!["Lock.swift", "block.ts", "package.json"].contains(where: GitFilePreview.generated))
        #expect(GitFilePreview.shown(5, reaching: nil) == 5)
        #expect(GitFilePreview.shown(5, reaching: 2) == 5)
        #expect(GitFilePreview.shown(5, reaching: 6) == 7, "the open file's row is there")
    }

    @Test func aCommitsTimesAreTheReadersOwn() {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 3_600)!
        let locale = Locale(identifier: "en_GB"), written = Date(timeIntervalSince1970: 1_798_809_803) // 2027-01-01 13:23:23 UTC
        let now = written.addingTimeInterval(24 * 3_600)
        func words(_ date: Date) -> String { GitWhen.words(date, now: now, calendar: calendar, locale: locale) }
        #expect(words(written) == "Yesterday at 14:23")
        #expect(words(now.addingTimeInterval(-4 * 3_600)) == "Today at 10:23")
        #expect(words(written.addingTimeInterval(-20 * 86_400)) == "12 Dec 2026 at 14:23")

        func author(_ zone: String?, _ kind: GitWhen.Event.Kind = .written) -> String? {
            GitWhen.author(.init(kind, written, zone), calendar: calendar, locale: locale)
        }
        #expect(author("-0500") == "8:23 GMT-5")
        #expect(author("+0530") == "18:53 GMT+5:30")
        #expect(author("+1100") == "2 Jan 2027 at 0:23 GMT+11", "their day was another")
        #expect(author("+0100") == nil, "the same clock")
        #expect(author("+0000") == nil, "a machine's setting more often than a place")
        #expect(author(nil) == nil)
        #expect(author("-0500", .committed) == nil)

        var commit = GitCommit(hash: String(repeating: "a", count: 40), parents: [], subject: "s", body: "", author: "Sam Example",
                               email: "sam@example.com", date: written, refs: [], zone: "+0000")
        #expect(GitWhen.events(commit).map(\.title) == ["Written"])
        commit.committer = GitPerson(name: "Sam Example", email: "sam@example.com", date: written.addingTimeInterval(5), zone: "+0000")
        #expect(GitWhen.events(commit).count == 1, "the same minute")
        commit.committer?.date = now
        #expect(GitWhen.events(commit).map(\.title) == ["Written", "Committed"])
    }
}
