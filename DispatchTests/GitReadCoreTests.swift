import Foundation
import DispatchWire
import XCTest
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// Shared git content, status and review policies, independent of the native helper transport.
final class GitReadCoreTests: XCTestCase, @unchecked Sendable {
    /// The app receives typed keys and values. Arguments, secondary reads and byte limits are asserted in the helper.
    private actor Script: GitSource {
        nonisolated let route: UInt64? = 0
        nonisolated let hostLabel: String? = nil
        var calls: [Api.GitItem] = []
        var answers: [Result<Api.GitState?, GitError>]

        init(_ answers: [Result<Api.GitState?, GitError>]) { self.answers = answers }

        func run(_ item: Api.GitItem) throws(GitError) -> Api.GitState? {
            calls.append(item)
            guard !answers.isEmpty else { throw .failed("Unexpected typed Git read") }
            return try answers.removeFirst().get()
        }

        func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws
            -> (data: Data, revision: FileRevision) { throw GitError.failed("Unexpected file read") }
    }

    private func reads(_ script: Script) -> GitQueries {
        GitQueries(source: script, root: "/repo", reading: { _, _, item in try await script.run(item) })
    }

    private let commitHash = String(repeating: "a", count: 40)
    private let parent = String(repeating: "b", count: 40)

    func testRawHeadersEnrichLogAndCommitWithoutCheckingSignatures() async throws {
        let commit = Api.GitLogCommit(hash: commitHash, author: "Sam Example", email: "sam@example.com", date: 1_800_000_000,
                                      signature: .ssh, zone: "+0230",
                                      committer: .init(name: "Pat Example", email: "pat@example.com", date: 1_800_000_001, zone: "-0100"))
        let script = Script([.success(.count(.init(count: 1))), .success(.page(.init(commits: [commit]))),
                             .success(.commit(.init(commit: commit)))])
        let page = try await reads(script).log(scope: .all, skip: 0, count: 10)
        XCTAssertEqual(page.commits.first?.signature, .ssh)
        XCTAssertEqual(page.commits.first?.zone, "+0230")
        let detail = try await reads(script).commit(commitHash)
        XCTAssertEqual(detail.commit.signature, .ssh)
        XCTAssertEqual(detail.commit.committer?.name, "Pat Example")
        XCTAssertEqual(detail.commit.committer?.zone, "-0100")
        let calls = await script.calls
        XCTAssertFalse(calls.contains { if case .signature = $0 { return true }; return false })
    }

    func testLogKeepsTruncatedPagesOpenAndRawReadsOptional() async throws {
        let item = Api.GitLogCommit(hash: commitHash)
        let script = Script([.success(.count(.init(count: 400))), .success(.page(.init(commits: [item], truncated: true)))])
        let page = try await reads(script).log(scope: .branch, match: .message("literal.*"), skip: 200, count: 200)
        XCTAssertEqual(page.commits.map(\.hash), [commitHash])
        XCTAssertFalse(page.exhausted)
        let calls = await script.calls
        let history = Api.GitHistory(filter: .message(.init(text: "literal.*")))
        XCTAssertEqual(calls, [.count(history), .page(.init(history: history, index: 0))])
        let empty = Script([.success(.count(.init(count: 400))), .success(.page(.init(truncated: true)))])
        let emptyPage = try await reads(empty).log(scope: .branch, match: .message("literal.*"), skip: 200, count: 200)
        XCTAssertTrue(emptyPage.exhausted, "a cut page with no complete record cannot advance")
    }

    func testUnbornHeadAndTypedCancellationStayDistinct() async throws {
        let empty = Script([.success(.branches(.init()))])
        let head = try await reads(empty).branches().head
        XCTAssertNil(head)
        let cancelled = Script([.failure(.source(.cancelled))])
        do { _ = try await reads(cancelled).branches(); XCTFail("cancellation became an unborn HEAD") }
        catch { XCTAssertEqual(error, .source(.cancelled)) }
        let unborn = Script([.success(.count(.init()))])
        let page = try await reads(unborn).log(scope: .branch, skip: 0, count: 200)
        XCTAssertEqual(page, GitLogPage(commits: [], exhausted: true))
    }

    func testCommitLettersPoliciesAndFirstParentMergeReads() async throws {
        let script = Script([.success(.commit(.init(commit: .init(hash: commitHash, parents: [parent, commitHash]),
                                                  files: [.init(path: "a.txt", kind: .added)])))])
        let detail = try await reads(script).commit(commitHash)
        XCTAssertEqual(detail.files.first?.kind, .added)
        XCTAssertEqual(GitLink.file(detail.commit, path: "a.txt", oldPath: nil).commit.merge, parent)
        let calls = await script.calls
        #if os(macOS)
        let requireLetters = true
        #else
        let requireLetters = false
        #endif
        XCTAssertEqual(calls, [.commit(.init(hash: commitHash, requireLetters: requireLetters))])
    }

    func testCommitSourceReadsTheRevisionWithLiteralPathsAndKeepsItsBound() async throws {
        let commit = GitLink.commit(.init(hash: commitHash, parents: [parent, commitHash]))
        let script = Script([.success(.source(.init(text: "new\n")))])
        let source = try await reads(script).commitSource(commit, path: "a[1].txt", oldPath: nil)
        XCTAssertEqual(source, "new\n")
        let calls = await script.calls
        XCTAssertEqual(calls, [.source(.init(commit: .init(hash: commitHash, merge: parent), paths: .init(path: "a[1].txt")))])
        let cut = Script([.failure(.failed("Over 2 MB · the terminal shows the rest"))])
        do { _ = try await reads(cut).commitSource(commit, path: "a[1].txt", oldPath: nil); XCTFail("cut source shown as whole") }
        catch { XCTAssertEqual(error, .failed("Over 2 MB · the terminal shows the rest")) }
    }

    func testUntrackedContentKeepsWholeLinesAtItsBound() {
        let cut = GitContent.untracked(path: "a.txt", data: Data("one\npar".utf8), size: 20)
        XCTAssertTrue(cut.truncated)
        XCTAssertTrue(cut.text.hasSuffix("@@ -0,0 +1 @@\n+one\n"))
        XCTAssertFalse(cut.text.contains("No newline"))
        let whole = GitContent.untracked(path: "a.txt", data: Data("one\nlast".utf8), size: 8)
        XCTAssertFalse(whole.truncated)
        XCTAssertTrue(whole.text.hasSuffix("+last\n\\ No newline at end of file\n"))
        XCTAssertEqual(GitContent.lineCount(Data()), 0)
        XCTAssertEqual(GitContent.lineCount(Data("one\nlast".utf8)), 2)
        XCTAssertEqual(GitContent.lineCount(Data("one\nlast\n".utf8)), 2)
        XCTAssertTrue(GitContent.untracked(path: "empty", data: Data(), size: 0).text.hasSuffix("+++ b/empty\n"))
        XCTAssertFalse(GitContent.untracked(path: "long", data: Data("partial".utf8), size: 100).text.contains("@@"))

        let crlfData = Data("first\r\n@@ -1,0 +1,0 @@\r\nBinary files a and b differ\r\n".utf8)
        let crlf = GitContent.untracked(path: "win.txt", data: crlfData, size: UInt64(crlfData.count))
        let parsed = GitDiffPresentation.parse(crlf.text)
        XCTAssertFalse(parsed.binary)
        XCTAssertEqual(parsed.hunks.count, 1)
        XCTAssertEqual(parsed.lines.map(\.text), ["first", "@@ -1,0 +1,0 @@", "Binary files a and b differ"])

        let newlinePath = GitContent.untracked(path: "bad\nBinary files a and b differ", data: Data("ok\n".utf8), size: 3)
        let parsedName = GitDiffPresentation.parse(newlinePath.text)
        XCTAssertFalse(parsedName.binary)
        XCTAssertEqual(parsedName.lines.map(\.text), ["ok"])
    }

    func testTheBinaryProbeUsesGitsFirstEightThousandBytes() {
        let binary = GitContent.untracked(path: "a.bin", data: Data([65, 0]), size: 100)
        XCTAssertTrue(binary.binary)
        XCTAssertEqual(binary.newSize, 100)
        XCTAssertTrue(binary.text.isEmpty)
        var data = Data(repeating: 65, count: 8_000)
        data.append(0)
        XCTAssertFalse(GitContent.isBinary(data))
        data[7_999] = 0
        XCTAssertTrue(GitContent.isBinary(data))
    }

    func testStatusCountsKeepAreasAndOnlyEnrichListedPaths() {
        let changes = [GitChange(path: "same", kind: .modified, area: .staged),
                       GitChange(path: "same", kind: .modified, area: .unstaged),
                       GitChange(path: "new", kind: .untracked, area: .untracked),
                       GitChange(path: "binary", kind: .untracked, area: .untracked)]
        let folded = GitStatusEnrichment.counts(changes, unstaged: GitParsers.numstat("3\t2\tsame\0"),
                                               staged: GitParsers.numstat("1\t0\tsame\0" + "9\t9\tstale\0")) { path in
            path == "new" ? .init(lines: 4, binary: false, size: 20) : .init(lines: nil, binary: true, size: 100)
        }
        XCTAssertEqual(folded.map(\.path), changes.map(\.path))
        XCTAssertEqual(folded.map(\.additions), [1, 3, 4, nil])
        XCTAssertEqual(folded.map(\.deletions), [0, 2, 0, nil])
        XCTAssertEqual(folded.last?.newSize, 100)
    }

    func testWorkingTreeSourceExcludesStagedFilesChangedAgainAndDeletions() {
        let staged = GitChange(path: "same", kind: .modified, area: .staged)
        let unstaged = GitChange(path: "same", kind: .modified, area: .unstaged)
        XCTAssertFalse(ReviewSourcePolicy.readsWorkingTree(staged, changes: [staged, unstaged]))
        XCTAssertTrue(ReviewSourcePolicy.readsWorkingTree(unstaged, changes: [staged, unstaged]))
        XCTAssertTrue(ReviewSourcePolicy.readsWorkingTree(staged, changes: [staged]))
        XCTAssertTrue(ReviewSourcePolicy.readsWorkingTree(staged, changes: [staged, .init(path: "other", kind: .modified, area: .unstaged)]))
        XCTAssertFalse(ReviewSourcePolicy.readsWorkingTree(.init(path: "gone", kind: .deleted, area: .unstaged), areas: []))
    }

    func testCommentAnchorsKeepRemovedAndNewSidesDistinct() {
        let removed = ReviewPlacement.anchor(.init(kind: .removed, old: 7, new: nil, text: "old"))
        XCTAssertEqual(removed?.line, ReviewLine(side: .old, number: 7))
        XCTAssertEqual(removed?.quote, ReviewQuote(kind: .removed, text: "old"))
        let added = ReviewPlacement.anchor(.init(kind: .added, old: nil, new: 8, text: "new"))
        XCTAssertEqual(added?.line, ReviewLine(side: .new, number: 8))
        let context = ReviewPlacement.anchor(.init(kind: .context, old: 7, new: 8, text: "same"))
        XCTAssertEqual(context?.line, ReviewLine(side: .new, number: 8))
        XCTAssertEqual(context?.quote.kind, .context)
        XCTAssertNil(ReviewPlacement.anchor(.init(kind: .added, old: nil, new: nil, text: "partial")))
    }

}
