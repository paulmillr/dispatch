import DispatchCore
import Foundation
import XCTest
import DispatchWire
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// The Commits tab's lanes and its texts: where each commit's dot sits, which lines
/// cross each row, which are the current branch's, and how deep lanes collapse.
@MainActor
final class GitGraphTests: RecordedCase {
    private let now = Date(timeIntervalSince1970: 1_760_700_000)

    /// Commits from "hash: parent parent" lines, newest first, as `git log` lists them.
    private func log(_ lines: [String]) -> [GitCommit] {
        lines.enumerated().map { index, line in
            let parts = line.split(separator: ":", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            let parents = parts.count > 1 ? parts[1].split(separator: " ").map(String.init) : []
            return GitCommit(hash: parts[0], parents: parents, subject: "Commit \(parts[0])", body: "", author: "Ivan",
                             email: "ivan@example.com", date: now.addingTimeInterval(Double(-index) * 3_600), refs: [])
        }
    }

    /// A host's log naming many parents per commit, and many refs per hash, lays out in time linear in the log:
    /// the helper bounds decoded data, lanes are indexed, and past `laneLimit` a line is only counted.
    func testAHostsParentsAndRefsLayOutInBoundedTime() {
        let huge = Api.GitLogCommit(hash: "f", parents: (0..<256).map { "p\($0)" }, refs: (0..<4096).map { Api.GitRef(name: "r\($0)", kind: .init(rawValue: 1)) })
        XCTAssertEqual(GitLink.commit(huge).parents, huge.parents)
        XCTAssertEqual(GitLink.commit(huge).refs.count, huge.refs.count)
        // Each commit merges 64 branches no other commit names: every one opens a lane.
        let commits = (0..<2_000).map { index in
            GitCommit(hash: "c\(index)", parents: ["c\(index + 1)"] + (0..<63).map { "m\(index)-\($0)" }, subject: "", body: "",
                      author: "Sam Example", email: "sam@example.com", date: now, refs: [])
        }
        let started = ContinuousClock.now
        let graph = GitGraph.layout(commits, head: "c0")
        XCTAssertLessThan(started.duration(to: .now), .seconds(10))
        XCTAssertEqual(graph.rows.count, commits.count)
        XCTAssertEqual(graph.rows.first?.lane, 0)
        XCTAssertTrue(graph.rows.allSatisfy { $0.lines.allSatisfy { $0.from < GitGraph.maxLanes && $0.to < GitGraph.maxLanes } })
        XCTAssertGreaterThan(graph.rows.last?.hidden ?? 0, 0, "the lanes past those drawn are counted")
        // Many refs a host lists for one hash merge in linear time.
        let records = (0..<20_000).map {
            GitRefRecord(refname: "refs/tags/t\($0)", hash: "c0", head: false, ref: GitRef(name: "t\($0)", kind: .tag, current: false))
        }
        let merging = ContinuousClock.now
        let merged = GitRefs.merge(Array(commits.prefix(1)), refs: records)
        XCTAssertLessThan(merging.duration(to: .now), .seconds(10))
        XCTAssertEqual(merged.first?.refs.count, 20_000)
    }

    private typealias Line = GitGraph.Line

    private func pass(_ lane: Int, current: Bool = true) -> Line { Line(kind: .pass, from: lane, to: lane, current: current) }
    private func into(_ from: Int, _ to: Int, current: Bool = true) -> Line { Line(kind: .into, from: from, to: to, current: current) }
    private func out(_ from: Int, _ to: Int, current: Bool = true) -> Line { Line(kind: .out, from: from, to: to, current: current) }

    func testAnEmptyLogDrawsNothing() {
        XCTAssertEqual(GitGraph.layout([], head: nil), GitGraph.empty)
        let top = GitGraph.layout([], head: nil, uncommitted: true)
        XCTAssertEqual(top.rows, [])
        XCTAssertEqual(top.top, GitGraph.Row(lane: 0, current: true, lines: [], hidden: 0), "the hollow dot stands alone")
        XCTAssertEqual(top.lanes, 1)
    }

    func testLinearHistoryIsOneGreenLane() {
        let graph = GitGraph.layout(log(["c: b", "b: a", "a"]), head: "c", uncommitted: true)
        XCTAssertEqual(graph.lanes, 1)
        XCTAssertEqual(graph.top?.lines, [out(0, 0)])
        XCTAssertEqual(graph.rows.map(\.lane), [0, 0, 0])
        XCTAssertTrue(graph.rows.allSatisfy(\.current))
        XCTAssertEqual(graph.rows[0].lines, [into(0, 0), out(0, 0)], "the uncommitted dot runs into HEAD")
        XCTAssertEqual(graph.rows[1].lines, [into(0, 0), out(0, 0)])
        XCTAssertEqual(graph.rows[2].lines, [into(0, 0)], "the root commit ends the lane")
        XCTAssertEqual(GitGraph.layout(log(["c: b", "b: a", "a"]), head: "c").rows[0].lines, [out(0, 0)],
                       "without uncommitted changes the tip has no line above")
    }

    /// The mockup's graph: a merge of a two-commit branch that forked from "r".
    func testAMergeOpensASecondLaneAndTheForkClosesIt() {
        let commits = log(["m: k f", "k: r", "f: g", "g: r", "r: s", "s"])
        let graph = GitGraph.layout(commits, head: "m")
        XCTAssertEqual(graph.lanes, 2)
        XCTAssertEqual(graph.rows.map(\.lane), [0, 0, 1, 1, 0, 0])
        XCTAssertEqual(graph.rows.map(\.current), [true, true, false, false, true, true])
        XCTAssertEqual(graph.rows[0].lines, [out(0, 0), out(0, 1, current: false)], "the merge's second parent curves right")
        XCTAssertEqual(graph.rows[1].lines, [into(0, 0), pass(1, current: false), out(0, 0)])
        XCTAssertEqual(graph.rows[2].lines, [pass(0), into(1, 1, current: false), out(1, 1, current: false)])
        XCTAssertEqual(graph.rows[3].lines, [pass(0), into(1, 1, current: false), out(1, 0, current: false)],
                       "the branch joins the lane already waiting for its parent")
        XCTAssertEqual(graph.rows[4].lines, [into(0, 0), out(0, 0)])
    }

    func testTwoTipsForkingFromOneCommitMeetAtIt() {
        // "x" (another branch, listed first) and "h" (HEAD) both come from "b": the current branch keeps lane 1, where
        // it started, and the other line meets it at "b".
        let commits = log(["x: b", "h: b", "b: a", "a"])
        let graph = GitGraph.layout(commits, head: "h")
        XCTAssertEqual(graph.rows.map(\.lane), [0, 1, 1, 1])
        XCTAssertEqual(graph.rows.map(\.current), [false, true, true, true])
        XCTAssertEqual(graph.rows[1].lines, [pass(0, current: false), out(1, 1)],
                       "the current branch does not merge into the other branch's lane")
        XCTAssertEqual(graph.rows[2].lines, [into(0, 1, current: false), into(1, 1), out(1, 1)])
        XCTAssertEqual(graph.lanes, 2)
    }

    func testABranchThatEndsGivesItsLaneBack() {
        // "o" is an orphan branch's only commit; later tips reuse its lane.
        let commits = log(["h: g", "o", "g: f", "t: f", "f"])
        let graph = GitGraph.layout(commits, head: "h")
        XCTAssertEqual(graph.rows[1].lane, 1)
        XCTAssertEqual(graph.rows[1].lines, [pass(0)], "a commit without parents draws no line below")
        XCTAssertEqual(graph.rows[3].lane, 1, "the next tip takes the freed lane")
        XCTAssertEqual(graph.rows[3].lines, [pass(0), out(1, 0, current: false)])
        XCTAssertEqual(graph.lanes, 2)
    }

    func testLanesBeyondEightCollapseIntoACount() {
        // Ten branches of two commits each over one root: every tip opens a lane, kept until its second commit joins
        // the root's lane.
        let tips = (0..<10).map { "t\($0): p\($0)" }, seconds = (0..<10).map { "p\($0): r" }
        let graph = GitGraph.layout(log(tips + seconds + ["r"]), head: "t0")
        XCTAssertEqual(graph.rows.prefix(10).map(\.lane), Array(0..<10))
        XCTAssertEqual(graph.lanes, GitGraph.maxLanes)
        XCTAssertEqual(graph.rows[7].hidden, 0)
        XCTAssertEqual(graph.rows[8].hidden, 1, "the ninth tip's own lane is hidden")
        XCTAssertEqual(graph.rows[9].hidden, 2, "two hidden lanes pass the tenth tip")
        XCTAssertEqual(graph.rows[9].lines, (0..<8).map { pass($0, current: $0 == 0) },
                       "only the drawn lanes' lines are kept")
        XCTAssertEqual(graph.rows[10].hidden, 2)
        XCTAssertEqual(graph.rows[19].lane, 9)
        XCTAssertEqual(graph.rows[19].hidden, 1)
        XCTAssertEqual(graph.rows[19].lines, [pass(0)], "a hidden lane's line into a drawn one is dropped, not drawn across")
        XCTAssertEqual(graph.rows[20].lines, [into(0, 0)])
        XCTAssertEqual(graph.rows[20].hidden, 0)
    }

    func testAFilteredLogDrawsDotsOnly() {
        let graph = GitGraph.layout(log(["c: b", "a: z"]), head: "c", uncommitted: true, linked: false)
        XCTAssertEqual(graph.rows.map(\.lane), [0, 0])
        XCTAssertTrue(graph.rows.allSatisfy { $0.lines.isEmpty })
        XCTAssertEqual(graph.lanes, 1)
    }

    func testHeadComesFromTheRefsThenTheStatus() {
        var commits = log(["x: h", "h: a", "a"])
        XCTAssertEqual(GitGraph.head(in: commits, status: nil, scope: .branch), "x", "a branch's log starts at HEAD")
        XCTAssertNil(GitGraph.head(in: commits, status: nil, scope: .all))
        let status = GitStatus(branch: "main", head: "h", changes: [], loadedAt: now)
        XCTAssertEqual(GitGraph.head(in: commits, status: status, scope: .all), "h")
        commits[1].refs = [GitRef(name: "main", kind: .branch, current: true)]
        XCTAssertEqual(GitGraph.head(in: commits, status: nil, scope: .all), "h")
        let graph = GitGraph.layout(commits, head: "h")
        XCTAssertEqual(graph.rows.map(\.current), [false, true, true])
    }

    // MARK: Texts

    #if canImport(AppKit)
    func testHeaderFooterAndAgeTexts() {
        let status = GitStatus(branch: "main", head: "c28855c", upstream: "origin/main", ahead: 2, changes: [
            GitChange(path: "a.ts", kind: .modified, area: .staged),
            GitChange(path: "a.ts", kind: .modified, area: .unstaged),
            GitChange(path: "b.ts", kind: .untracked, area: .untracked),
        ], loadedAt: now)
        // One wording for the checkout: the header's branch segment.
        XCTAssertEqual(GitChangesText.branch(status), "main")
        let detached = GitStatus(head: "c28855c", changes: [], loadedAt: now)
        XCTAssertEqual(GitChangesText.branch(detached), "detached at c28855c")
        XCTAssertEqual(FilesHeader.branchHelp(detached), "detached at c28855c")
        var tracking = status
        tracking.upstream = "origin/main"
        tracking.ahead = 0
        tracking.behind = 0
        XCTAssertEqual(FilesHeader.branchHelp(tracking), "main · up to date with origin/main")
        tracking.ahead = 2
        tracking.behind = 1
        XCTAssertEqual(FilesHeader.branchHelp(tracking), "main · 2 ahead, 1 behind of origin/main")
        XCTAssertEqual(status.changedFiles, 2, "the uncommitted row counts a file staged and unstaged once")
        XCTAssertEqual(GitCommitsText.files(1), "1 file")
        let page = GitLog(commits: log(["b: a", "a"]), exhausted: false, scope: .all, filter: "", loadedAt: now)
        XCTAssertEqual(GitCommitsText.footer(page), "2 loaded · scroll for more")
        var all = page
        all.exhausted = true
        all.commits.removeLast()
        XCTAssertEqual(GitCommitsText.footer(all), "1 loaded · all")
        XCTAssertEqual(GitCommitsText.ago(now.addingTimeInterval(-35 * 60), at: now), "35 min ago")
        XCTAssertEqual(GitCommitsText.ago(now.addingTimeInterval(-3_600), at: now), "1 hour ago")
        XCTAssertEqual(GitCommitsText.ago(now.addingTimeInterval(-3 * 86_400), at: now), "3 days ago")
        XCTAssertEqual(GitCommitsText.ago(now.addingTimeInterval(30), at: now), "just now", "clock skew reads now")
    }
    #endif

    #if canImport(AppKit)
    func testAgesMoveWithTheClock() {
        // The rows and the detail read the clock on every minute's tick: the same commit reads older as time passes.
        let date = now.addingTimeInterval(-59 * 60)
        XCTAssertEqual([0, 60, 3 * 3_600].map { FilesFormatting.age(date, at: now.addingTimeInterval(Double($0))) },
                       ["59m", "1h", "3h"])
        XCTAssertEqual([0, 60, 23 * 3_600 + 60].map { GitCommitsText.ago(date, at: now.addingTimeInterval(Double($0))) },
                       ["59 min ago", "1 hour ago", "1 day ago"])
    }
    #endif

    #if canImport(AppKit)
    func testTheFilterDraftKeepsWhatIsTypedAndAppliesItTrimmed() {
        // "fix " typed: the pause applies "fix", and the field keeps the space for the next word.
        XCTAssertEqual(GitCommitsFilter.applied("fix ", filter: ""), "fix")
        XCTAssertNil(GitCommitsFilter.applied("fix ", filter: "fix"), "nothing new to apply after the trailing space")
        XCTAssertFalse(GitCommitsFilter.settled("fix ", filter: "fix", editing: true), "the draft stays while typing")
        XCTAssertEqual(GitCommitsFilter.applied("fix bug", filter: "fix"), "fix bug")
        // Once the field is left, a draft that says what the filter does gives way to it; a pending one does not.
        XCTAssertTrue(GitCommitsFilter.settled("fix ", filter: "fix", editing: false))
        XCTAssertFalse(GitCommitsFilter.settled("fix bug", filter: "fix", editing: false))
        XCTAssertFalse(GitCommitsFilter.settled(nil, filter: "fix", editing: false))
        XCTAssertEqual(GitCommitsFilter.applied("  ", filter: "fix"), "", "spaces alone clear the filter")
        XCTAssertNil(GitCommitsFilter.applied(nil, filter: "fix"))
    }
    #endif

    #if canImport(AppKit)
    func testANarrowListDrawsFewerLanes() {
        // The graph takes a fifth of the list at most: two lanes at 320 pt, five at 500, never past eight.
        XCTAssertEqual(GitGraphCell.maxLanes(width: 320, scale: 1), 2)
        XCTAssertEqual(GitGraphCell.maxLanes(width: 500, scale: 1), 5)
        XCTAssertEqual(GitGraphCell.maxLanes(width: 2_000, scale: 1), GitGraph.maxLanes)
        XCTAssertEqual(GitGraphCell.maxLanes(width: 500, scale: 1.25), 3, "a larger text size takes more room a lane")
        XCTAssertEqual(GitGraphCell.maxLanes(width: 0, scale: 1), GitGraph.maxLanes, "not laid out yet")
        let tips = (0..<10).map { "t\($0): p\($0)" }, seconds = (0..<10).map { "p\($0): r" }
        let graph = GitGraph.layout(log(tips + seconds + ["r"]), head: "t0", maxLanes: 3)
        XCTAssertEqual(graph.lanes, 3)
        XCTAssertEqual(graph.rows[3].hidden, 1, "the fourth tip's own lane is counted, not drawn")
        XCTAssertTrue(graph.rows.allSatisfy { $0.lines.allSatisfy { $0.from < 3 && $0.to < 3 } })
        // The refs take a third of the list, never under 64 pt.
        XCTAssertEqual(GitRefChips.maxWidth(list: 620), 207)
        XCTAssertEqual(GitRefChips.maxWidth(list: 120), 64)
    }
    #endif

    #if canImport(AppKit)
    func testFullTimesAndTheCommitterLine() {
        let date = Date(timeIntervalSince1970: 1792349447)
        XCTAssertEqual(GitCommitsText.fullTime(date, zone: "+0000"), "2026-10-18 18:50:47 +0000")
        XCTAssertEqual(GitCommitsText.fullTime(date, zone: "-0730"), "2026-10-18 11:20:47 -0730", "in the commit's own offset")
        XCTAssertEqual(GitCommitsText.fullTime(date, zone: nil, local: TimeZone(secondsFromGMT: 19_800)!),
                       "2026-10-19 00:20:47 +0530", "without one, in this Mac's")
        let commit = GitCommit(hash: String(repeating: "a", count: 40), parents: [], subject: "", body: "", author: "Sam Example",
                               email: "sam@example.com", date: date, refs: [])
        let later = date.addingTimeInterval(2 * 3_600)
        let now = date.addingTimeInterval(3 * 3_600)
        XCTAssertEqual(GitCommitsText.committed(GitPerson(name: "Robin Example", email: "robin@example.com", date: later,
                                                          zone: "+0000"), of: commit, at: now),
                       "Committed by Robin Example · 1 hour ago")
        XCTAssertEqual(GitCommitsText.committed(GitPerson(name: "Sam Example", email: "sam@example.com", date: later,
                                                          zone: "+0000"), of: commit, at: now),
                       "Committed 1 hour ago", "the author, later: a rebase or an amend")
        XCTAssertEqual(GitCommitsText.committed(GitPerson(name: "Robin Example", email: "robin@example.com", date: date,
                                                          zone: "+0000"), of: commit, at: now),
                       "Committed by Robin Example")
    }
    #endif

    #if canImport(AppKit)
    func testChipsPutTheCheckedOutBranchFirst() {
        let refs = [GitRef(name: "v2.4.0", kind: .tag, current: false), GitRef(name: "origin/main", kind: .remote, current: false),
                    GitRef(name: "main", kind: .branch, current: true), GitRef(name: "dev", kind: .branch, current: false)]
        XCTAssertEqual(GitRefChip.ordered(refs).map(\.name), ["main", "dev", "origin/main", "v2.4.0"])
        XCTAssertTrue(GitRefChip.filled(refs[2]))
        XCTAssertFalse(GitRefChip.filled(refs[3]))
    }
    #endif
}

#if canImport(AppKit)
extension GitGraphTests {
    func testCommitAuthorsShowAsInitialsThenNamesAsTheListWidens() {
        XCTAssertEqual(GitAuthorColumn.initials("Sam Example"), "SE")
        XCTAssertEqual(GitAuthorColumn.initials("sam q. example"), "SE", "first and last words")
        XCTAssertEqual(GitAuthorColumn.initials("Robin"), "R")
        XCTAssertEqual(GitAuthorColumn.initials("dependabot[bot]"), "D")
        XCTAssertEqual(GitAuthorColumn.initials(""), "")
        XCTAssertEqual(GitAuthorColumn.name("Sam Example"), "Sam Example")
        let long = GitAuthorColumn.name("Alexandra Example-Sampleton")
        XCTAssertEqual(long.count, GitAuthorColumn.nameLimit)
        XCTAssertEqual(long, "Alexandra Example-S…")

        let typography = AppTypography()
        let widths = stride(from: 200.0, through: 1_400, by: 20).map { GitAuthorColumn.style(width: $0, typography: typography) }
        XCTAssertEqual(widths.first, .hidden)
        XCTAssertEqual(widths.last, .name)
        XCTAssertTrue(widths.contains(.initials))
        let ranks = widths.map { [GitAuthorColumn.Style.hidden, .initials, .name].firstIndex(of: $0)! }
        XCTAssertEqual(ranks, ranks.sorted(), "wider lists show more, never less")
        XCTAssertGreaterThan(GitAuthorColumn.width(.name, typography: typography), GitAuthorColumn.width(.initials, typography: typography))
        // The Files list's column header and the preview header are one height, at every text size.
        for size in [10.0, 14, 20] {
            XCTAssertGreaterThanOrEqual(FilesColumns.headerHeight(AppTypography(contentSize: size)), 40)
        }
    }

    /// A commit's summary and files over its diff: at most a third of the pane by default (160 pt at least), never more
    /// than their own height; a dragged height holds within the minima, the diff keeping 160 pt.
    func testCommitDetailSummaryHeightRule() {
        func top(_ natural: CGFloat, _ height: CGFloat, _ preferred: CGFloat? = nil) -> CGFloat {
            GitCommitDetailStack.top(natural: natural, height: height, preferred: preferred)
        }
        XCTAssertEqual(top(900, 900), 300, "a third of the pane")
        XCTAssertEqual(top(900, 420), 160, "160 pt at least")
        XCTAssertEqual(top(120, 900), 120, "a short summary keeps its own height")
        XCTAssertEqual(top(900, 300), 140, "the diff keeps 160 pt")
        XCTAssertEqual(top(900, 900, 500), 500, "a dragged height")
        XCTAssertEqual(top(900, 900, 10), 64, "at least 64 pt")
        XCTAssertEqual(top(200, 900, 500), 200, "never past the summary's own height")
        XCTAssertEqual(top(900, 900, 800), 740)
        XCTAssertEqual(GitCommitDetailStack.clamped(1_000, natural: 600, height: 900), 600)
        XCTAssertEqual(GitCommitDetailStack.clamped(1_000, natural: 900, height: 900), 740)
        XCTAssertEqual(GitCommitDetailStack.clamped(20, natural: 900, height: 900), 64)
        XCTAssertEqual(GitCommitDetailStack.clamped(333.4, natural: 900, height: 900), 333)
    }
}
#endif
