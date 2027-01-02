import DispatchCore
import DispatchWire
import Foundation
import SwiftUI
import XCTest
@testable import DispatchApp

/// What Commits reads beyond its log, over a real repository: where the branch left main, the sizes of the
/// rows in sight, and no diff read until a file is opened.
@MainActor
final class GitOverviewTests: RecordedCase {
    private struct Fixture {
        let coordinator: FilesCoordinator
        let session: FilesSession
        let sleeper: FilesLoadingTests.Sleeper
        let clock: FilesLoadingTests.Clock
        let repo: GitRepo

        @MainActor func idle(file: StaticString = #filePath, line: UInt = #line) async throws {
            try await TestSupport.eventually(file: file, line: line) {
                !coordinator.git.busy(session.id) && coordinator.loader.waiting(session.id) != nil
            }
        }

        /// A prompt in the tab's shell: everything is read again.
        @MainActor func prompt(file: StaticString = #filePath, line: UInt = #line) async throws {
            clock.now += 1
            coordinator.shellPromptedNow(session.id)
            try await idle(file: file, line: line)
        }
    }

    /// A section's heading and its commits' subjects.
    private func sections(_ session: FilesSession) -> [String] {
        session.history.sections.map { section in
            let heading = section.heading.map { ([$0.trunk].compactMap { $0 } + $0.tags).joined(separator: " ") + ": " } ?? ""
            return heading + section.commits.map(\.subject).joined(separator: ", ")
        }
    }

    /// `feature` two commits ahead of where it left main, which has gone on by one since; then a change not committed.
    private func fixture() async throws -> Fixture {
        let repo = try await GitRepo.make()
        try await repo.write("src/app.ts", "one\ntwo\nthree\n")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Start", at: 1_759_000_000)
        try await repo.git("tag", "0.1.0")
        try await repo.write("README.md", "# api\n")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Describe it", at: 1_759_100_000)
        try await repo.git("checkout", "-q", "-b", "feature")
        try await repo.write("src/app.ts", "one\n2\nthree\n")
        try await repo.write("src/new.ts", "a\nb\n")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Count in digits", at: 1_759_200_000)
        try await repo.write("src/app.ts", "one\n2\n3\n")
        try await repo.git("rm", "-q", "src/new.ts")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "All of them", at: 1_759_300_000)
        try await repo.git("checkout", "-q", "main")
        try await repo.write("LICENSE", "MIT\n")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "License it", at: 1_759_400_000)
        try await repo.git("checkout", "-q", "feature")
        try await repo.write("src/app.ts", "one\n2\n3\n4\n")

        let coordinator = FilesCoordinator { nil }
        let sleeper = FilesLoadingTests.Sleeper(), clock = FilesLoadingTests.Clock()
        let source = HelperFilesSource(endpoint: .local, home: System.home.path, hostLabel: nil)
        let session = coordinator.session(for: System.uuid())
        session.visible = true
        session.presented = true
        session.tab = .commits
        let path = repo.path
        coordinator.loader.environment = FilesLoader.Environment(
            resolve: { _, _ in .available(source) }, directory: { _ in path }, track: { _ in }, preferences: { .init() },
            sleep: { try await sleeper.sleep($0) }, now: { clock.now })
        coordinator.git.environment = GitLoader.Environment(sleep: { _ in }, now: { clock.now })
        coordinator.observe(session)
        return Fixture(coordinator: coordinator, session: session, sleeper: sleeper, clock: clock, repo: repo)
    }

    /// The git items the app asked its helper for, by kind.
    private func asked(_ kind: String) -> Int {
        AppHelper.asked.withLock { $0 }.filter { call in
            guard case .git(.open(let open)) = call.command else { return false }
            return String(describing: open.key.item).prefix(while: { $0 != "(" }) == kind
        }.count
    }

    /// A commit opens with its files, in one step; the one open before it stays until then, and one read before opens at once.
    func testACommitOpensWithItsFiles() async throws {
        let f = try await fixture(), session = f.session
        try await TestSupport.eventually { session.history.trunkName != nil && session.status != nil }
        session.pickOverview()
        let hashes = session.history.commits.map(\.hash)
        session.pick(hashes[0])
        XCTAssertEqual(session.commitPending, hashes[0])
        XCTAssertEqual(session.selectedCommit, FilesSession.uncommitted, "nothing folds before there is something to show")
        try await TestSupport.eventually { session.selectedCommit == hashes[0] && session.overviewFiles?.isEmpty == false }
        XCTAssertNil(session.commitPending)
        session.pick(hashes[1])
        try await TestSupport.eventually { session.selectedCommit == hashes[1] && session.overviewFiles?.isEmpty == false }
        session.pick(hashes[0])
        XCTAssertEqual(session.selectedCommit, hashes[0])
        XCTAssertEqual(session.commitDetail?.commit.hash, hashes[0], "its files with it")

        // Read ahead, it opens at once too; the arrow keys go on from a commit still to open.
        session.commitAhead = hashes[2]
        try await TestSupport.eventually { session.commitDetails[hashes[2]] != nil }
        XCTAssertEqual(session.selectedCommit, hashes[0])
        session.pick(hashes[2])
        XCTAssertEqual(session.selectedCommit, hashes[2])
        session.pick(hashes[3])
        XCTAssertEqual(session.historySelection(after: -1), hashes[2])
    }

    func testTheHistorySplitsAtAMainThatWentOnAndAtItsTags() async throws {
        let f = try await fixture(), session = f.session
        try await TestSupport.eventually { session.history.trunkName != nil && session.status != nil }
        XCTAssertEqual(sections(session), ["All of them, Count in digits", "main: Describe it", "0.1.0: Start"],
                       "main's own newest commit is not the branch's")
        let hashes = session.history.commits.map(\.hash)
        XCTAssertEqual(session.historyRows.map(\.id), [FilesSession.uncommitted, hashes[0], hashes[1], "heading:" + hashes[2], hashes[2],
                                                       "heading:" + hashes[3], hashes[3]])

        // ↑ ↓ go past the headings.
        session.pickOverview()
        XCTAssertEqual(session.selectedCommit, FilesSession.uncommitted, "the overview opens on what is not committed")
        session.selectedCommit = hashes[1]
        XCTAssertEqual(session.historySelection(after: 1), hashes[2])
        session.selectedCommit = hashes[3]
        XCTAssertNil(session.historySelection(after: 1))

        // A release tagged since: its tag comes over its commit without another one made.
        try await f.repo.git("tag", "0.2.0", "feature~1")
        try await f.prompt()
        try await TestSupport.eventually { sections(session).first == "All of them" }
        XCTAssertEqual(sections(session), ["All of them", "0.2.0: Count in digits", "main: Describe it", "0.1.0: Start"])

        // A search is one list: its rows do not follow parent to child.
        session.logFilter = "digits"
        try await TestSupport.eventually { session.log?.filter == "digits" }
        XCTAssertEqual(sections(session), ["Count in digits"])

        // Main's own history has no main to part from, only its tags.
        session.logFilter = ""
        session.showLog(scope: .branch, ref: "refs/heads/main")
        try await TestSupport.eventually { session.log?.ref == "refs/heads/main" && session.log?.filter == "" }
        XCTAssertEqual(sections(session), ["License it, Describe it", "0.1.0: Start"])
    }

    func testRowsInSightGetTheirSizesFromOneReadEach() async throws {
        let f = try await fixture(), session = f.session
        try await TestSupport.eventually { session.log != nil && session.status != nil }
        try await f.idle()
        XCTAssertEqual(asked("sizes"), 0, "no row in sight, nothing asked")
        let commits = try XCTUnwrap(session.log?.commits)
        session.sizesWanted = Set(commits.map(\.hash))
        try await TestSupport.eventually { session.commitSizes.count == commits.count }
        let sizes = Dictionary(uniqueKeysWithValues: commits.map { ($0.subject, session.commitSizes[$0.hash]) })
        XCTAssertEqual(sizes["All of them"], GitCommitSize(files: 2, additions: 1, deletions: 3))
        XCTAssertEqual(sizes["Count in digits"], GitCommitSize(files: 2, additions: 3, deletions: 1))
        XCTAssertEqual(sizes["Start"], GitCommitSize(files: 1, additions: 3, deletions: 0))
        XCTAssertEqual(asked("sizes"), 1, "every row's at once")
        XCTAssertEqual(session.size(of: FilesSession.uncommitted), GitCommitSize(files: 1, additions: 1, deletions: 0))
        try await f.prompt()
        XCTAssertEqual(asked("sizes"), 1, "a commit's size never changes")
    }

    func testNoDiffIsReadUntilAFileIsOpened() async throws {
        let f = try await fixture(), session = f.session
        try await TestSupport.eventually { session.log != nil && session.status != nil }
        session.pickOverview()
        try await f.idle()
        XCTAssertEqual(session.overviewFiles?.map(\.path), ["src/app.ts"])
        XCTAssertNil(session.changesDiff)
        XCTAssertEqual(asked("change"), 0)
        let file = try XCTUnwrap(session.overviewFiles?.first)
        session.toggleFile(file)
        XCTAssertEqual(session.openedFile, file.id)
        try await TestSupport.eventually { session.changesDiff?.diff != nil }
        session.toggleFile(file)
        XCTAssertNil(session.openedFile, "chosen again it closes")
        try await TestSupport.eventually { session.changesDiff == nil }

        // Another commit opens on its files, whatever was open in the last one.
        session.openFile(file)
        session.selectedCommit = session.history.commits.first?.hash
        XCTAssertNil(session.openedFile)
        XCTAssertNil(session.commitFile)
        try await TestSupport.eventually { session.overviewFiles != nil }
        try await f.idle()
        XCTAssertEqual(asked("file"), 0)

        // An opened change that is committed closes rather than open what now stands in its place.
        session.selectedCommit = FilesSession.uncommitted
        session.openFile(file)
        try await f.repo.write("src/other.ts", "x\n")
        try await f.repo.git("commit", "-q", "-a", "-m", "One more", at: 1_759_500_000)
        try await f.prompt()
        try await TestSupport.eventually { session.status?.changes.contains { $0.path.hasPrefix("src/other") } == true }
        XCTAssertNil(session.openedFile)
    }

    // MARK: Rules

    func testBarsGrowWithTheLinesAndStayInTheirRoom() {
        let length = { GitSizeBar.length($0, width: 36) }
        XCTAssertEqual(length(0), 0, "no lines, no bar")
        XCTAssertEqual(length(1), 3, "one line is still seen")
        XCTAssertEqual(length(50), 18, accuracy: 0.01)
        XCTAssertEqual(length(200), 36)
        XCTAssertEqual(length(1_000_000), 36)
    }

    /// The dot holds both: how large by its width, what kind of change by its cut.
    func testDotsGrowWithTheCommitAndAreCutByWhatItRemoved() {
        let typography = AppTypography()
        let side = { (lines: Int) in GitHistoryDot.side(GitCommitSize(files: 1, additions: lines, deletions: 0), uncommitted: false, typography) }
        XCTAssertEqual(side(0), GitHistoryDot.side(nil, uncommitted: false, typography), "one not read yet takes the least room")
        XCTAssertLessThan(side(100), side(1_000))
        XCTAssertLessThan(side(1_000), side(10_000))
        XCTAssertEqual(side(10_000), GitHistoryDot.widest(typography), accuracy: 0.5)
        XCTAssertEqual(side(852_352), side(10_000))
        XCTAssertLessThanOrEqual(GitHistoryDot.side(GitCommitSize(files: 1, additions: 99_999, deletions: 0), uncommitted: true, typography),
                                 GitHistoryDot.widest(typography), "a ring stays in the same room")
        XCTAssertLessThanOrEqual(GitHistoryDot.widest(typography) / 2, GitCommitsView.line)
        let removed = { GitCommitSize(files: 1, additions: $0, deletions: $1).removedShare }
        XCTAssertEqual(removed(30, 10), 0.25)
        XCTAssertEqual(removed(0, 10), 1)
        XCTAssertEqual(removed(1_000, 5), 0, "too thin to see")
        XCTAssertEqual(removed(0, 0), 0)
    }

    /// More follows the message's last shown words on their line: the text is cut where both fit.
    func testAMessageIsCutWithRoomForMoreOnItsLastLine() throws {
        let size: CGFloat = 13.5, width: CGFloat = 300
        let words = Array(repeating: "retries", count: 60).joined(separator: " ")
        XCTAssertNil(GitMessageText.cut("Short.", lines: 3, width: width, size: size), "all of it shows")
        XCTAssertNil(GitMessageText.cut("one\ntwo\nthree", lines: 3, width: width, size: size))

        let cut = try XCTUnwrap(GitMessageText.cut(words, lines: 3, width: width, size: size))
        XCTAssertTrue(words.hasPrefix(cut))
        XCTAssertTrue(cut.hasSuffix("retries"), "whole words: \(cut)")
        // With "… More" it still takes three lines, and another word would not.
        let height = { (text: String) in
            (text as NSString).boundingRect(with: NSSize(width: width, height: 10_000), options: .usesLineFragmentOrigin,
                                            attributes: [.font: NSFont.systemFont(ofSize: size)]).height
        }
        XCTAssertEqual(height(cut + "… More"), height("a\nb\nc"), accuracy: 1)
        XCTAssertGreaterThan(height(cut + " retries… More"), height("a\nb\nc") + 1)

        // Cut between paragraphs: after the last words, not on the blank line under them.
        XCTAssertEqual(GitMessageText.cut("One.\n\nTwo.\n\nThree.", lines: 2, width: width, size: size), "One")
        XCTAssertEqual(GitMessageText.cut("One.\nTwo.\nThree.", lines: 2, width: width, size: size), "One.\nTwo")
        // A word longer than the line is cut inside.
        let long = String(repeating: "x", count: 400)
        XCTAssertTrue(long.hasPrefix(try XCTUnwrap(GitMessageText.cut(long, lines: 2, width: width, size: size))))
        XCTAssertNotNil(GitMessageText.cut(words, lines: 3, width: 20, size: size), "no room for anything")
    }

    func testPathsGiveUpWholeFoldersFromTheirStart() {
        XCTAssertEqual(GitOverviewText.shortened("Dispatch/Views/Git"), ["Dispatch/Views/Git/", "…/Views/Git/", "…/Git/", "…/"])
        XCTAssertEqual(GitOverviewText.shortened(""), [""])
    }

    /// Files and Commits stand on the terminal scheme's background: a dark scheme in a light app has the dark app's inks.
    func testTextSuitsTheSchemeItStandsOn() {
        let theme = SidebarThemeStore.shared.current, scheme = ChatThemeStore.shared.current
        addTeardownBlock { @MainActor in SidebarThemeStore.shared.current = theme; ChatThemeStore.shared.current = scheme }
        var dark = ChatTheme(), light = ChatTheme()
        dark.isDark = true
        light.isDark = false
        let cases: [(SidebarTheme, ChatTheme, SidebarTheme)] = [
            (.light, dark, .dark), (.light, light, .light), (.dark, dark, .dark), (.dark, light, .light), (.nautical, dark, .nautical), (.nautical, light, .light),
        ]
        var reds: [Bool: Set<Color>] = [:]
        for (app, scheme, expected) in cases {
            SidebarThemeStore.shared.current = app
            ChatThemeStore.shared.current = scheme
            XCTAssertEqual(Chrome.content.theme, expected)
            // Removed is the app's own red for that side, whatever the scheme calls red.
            XCTAssertNotEqual(GitChangeBadge.color(.deleted), scheme.red)
            XCTAssertEqual(GitSizeColor.removed, GitChangeBadge.color(.deleted))
            reds[expected.isDark, default: []].insert(GitChangeBadge.color(.deleted))
        }
        XCTAssertEqual(reds.mapValues(\.count), [true: 1, false: 1])
        XCTAssertNotEqual(reds[true], reds[false])
    }

    func testAuthorsShowAsThePaneHasRoom() {
        let typography = AppTypography()
        XCTAssertEqual([300, typography.expanded(460) - 1, typography.expanded(460), 899, 900].map { GitAuthorColumn.style(width: $0, typography: typography) },
                       [.hidden, .hidden, .initials, .initials, .name])
    }

    /// The names' column fits the longest, so that short ones stand by the ages too.
    func testTheAuthorsColumnFitsTheNames() {
        let font = NSFont.systemFont(ofSize: 12), width = { (names: Set<String>) in GitHistoryGraph.width(names, font: font, most: 100) }
        XCTAssertEqual(width([]), 0)
        XCTAssertLessThan(width(["Sam"]), width(["Sam", "Sam Example"]))
        XCTAssertEqual(width(["Sam Example", "Somebody With A Very Long Name Indeed"]), 100)
    }

    /// The branch shown keeps its sizes beside a merged one, whose dots are plain; the titles leave room for the lanes.
    func testOnlyOtherBranchesHavePlainDots() {
        func commit(_ hash: String, _ parents: String...) -> GitCommit {
            GitCommit(hash: hash, parents: parents, subject: hash, body: "", author: "Sam Example", email: "sam@example.com", date: Date(timeIntervalSince1970: 0), refs: [])
        }
        let graph = GitGraph.layout([commit("a", "b"), commit("b", "d", "c"), commit("c", "e"), commit("d", "e"), commit("e", "f"), commit("f")], head: "a")
        let rails = graph.rows.map { GitRail(row: $0, lanes: graph.lanes, x: 24, step: 14, trunk: false) }
        XCTAssertEqual(graph.lanes, 2)
        XCTAssertEqual(rails.map(\.other), [false, false, true, false, false, false])
        XCTAssertEqual(rails.map(\.dot), [24, 24, 38, 24, 24, 24])
        XCTAssertFalse(GitRail(row: GitRail.straight, x: 24, step: 14).other, "a list without lanes has every size")
        XCTAssertEqual(GitCommitsView.lanes(420), 3)
        XCTAssertEqual(GitCommitsView.lanes(700), 5)
        XCTAssertEqual(GitCommitsView.lanes(1_400), GitGraph.maxLanes)
    }

}
