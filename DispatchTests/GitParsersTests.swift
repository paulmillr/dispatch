import DispatchCore
import Foundation
import XCTest
import DispatchWire
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// Ref merging, file marks, committer distinction, signature presentation and listing name validation.
final class GitParsersTests: RecordedCase {
    func testDistinctCommitterDetectsDifferentCommitterOrTime() {
        let a = String(repeating: "a", count: 40)
        let author = GitPerson(name: "Robin Example", email: "robin@example.com",
                               date: Date(timeIntervalSince1970: 1792349447), zone: "+0200")
        let committer = GitPerson(name: "GitHub", email: "noreply@github.com",
                                  date: Date(timeIntervalSince1970: 1792363575), zone: "-0730")
        var commit = GitCommit(hash: a, parents: [], subject: "", body: "", author: "Robin Example", email: "robin@example.com",
                               date: Date(timeIntervalSince1970: 1792349447), refs: [])
        XCTAssertNil(commit.distinctCommitter, "not read yet")
        commit.committer = author
        XCTAssertNil(commit.distinctCommitter, "the author committed it then")
        commit.committer?.date = Date(timeIntervalSince1970: 1792363575)
        XCTAssertEqual(commit.distinctCommitter?.name, "Robin Example", "committed later: rebased or amended")
        commit.committer = committer
        XCTAssertEqual(commit.distinctCommitter?.name, "GitHub")
    }

    #if canImport(AppKit)
    func testSignatureTextFormatsVerdictsAndDetails() {
        let check = GitSignatureCheck(verdict: .good(certified: true), kind: .gpg,
                                      signer: "Sam Example <sam@example.com>",
                                      key: "0123456789ABCDEF0123456789ABCDEF89ABCDEF")
        XCTAssertEqual(GitSignatureText.short(check), "Verified")
        XCTAssertEqual(GitSignatureText.detail(check, kind: .gpg),
                       "Sam Example <sam@example.com> · GPG key ID: 0123456789ABCDEF0123456789ABCDEF89ABCDEF")
        XCTAssertEqual(GitSignatureText.detail(nil, kind: .gpg), "Checking the GPG signature…")
        XCTAssertEqual(GitSignatureText.short(nil), "Checking…")
        var uncertified = check
        uncertified.verdict = .good(certified: false)
        XCTAssertEqual(GitSignatureText.short(uncertified), "Signed · key not certified",
                       "an uncertified key reads apart from a certified one, not by colour alone")
        XCTAssertEqual(GitSignatureText.detail(uncertified, kind: .gpg),
                       "Good GPG signature, key not certified · Sam Example <sam@example.com> · GPG key ID: 0123456789ABCDEF0123456789ABCDEF89ABCDEF")
        XCTAssertEqual(GitSignatureText.detail(GitSignatureCheck(verdict: .good(certified: true)), kind: .gpg), "Good GPG signature")
        let ssh = GitSignatureCheck(verdict: .good(certified: true), kind: .ssh, signer: "sam@x.com", key: "SHA256:abcDEF")
        let unchecked = GitSignatureCheck(verdict: .unchecked("cannot run /nonexistent: No such file or directory"))
        XCTAssertEqual(GitSignatureText.short(unchecked), "Unverified")
        XCTAssertEqual(GitSignatureText.detail(unchecked, kind: .gpg),
                       "Signed with GPG · couldn’t check: cannot run /nonexistent: No such file or directory")
        XCTAssertEqual(GitSignatureText.detail(ssh, kind: .gpg), "sam@x.com · SSH key: SHA256:abcDEF", "the check's own kind")
        XCTAssertEqual(GitSignatureText.short(GitSignatureCheck(verdict: .bad)), "Bad signature")
    }
    #endif

    func testRefsClassifyDecorationsAndAddWhatTheyLeftOut() {
        let head = "8c55745e219a449f587bbd4ad476d0f376670a0d"
        let root = "7b984b71ab4bcb7cb46ccfa9ffde329d32f8d0b8"
        let records = [
            GitLink.ref(Api.GitRefRecord(refname: "refs/heads/feat/webhook", hash: head, head: false,
                                         reference: Api.GitRef(name: "feat/webhook", kind: .init(rawValue: 1), current: false))),
            GitLink.ref(Api.GitRefRecord(refname: "refs/heads/main", hash: head, head: true,
                                         reference: Api.GitRef(name: "main", kind: .init(rawValue: 1), current: true))),
            GitLink.ref(Api.GitRefRecord(refname: "refs/remotes/origin/main", hash: root, head: false,
                                         reference: Api.GitRef(name: "origin/main", kind: .init(rawValue: 2), current: false))),
            GitLink.ref(Api.GitRefRecord(refname: "refs/tags/v1", hash: head, head: false,
                                         reference: Api.GitRef(name: "v1", kind: .init(rawValue: 3), current: false))),
            GitLink.ref(Api.GitRefRecord(refname: "refs/tags/v2.4.0", hash: head, head: false,
                                         reference: Api.GitRef(name: "v2.4.0", kind: .init(rawValue: 3), current: false))),
        ]
        XCTAssertEqual(records.compactMap(\.ref).map(\.kind), [.branch, .branch, .remote, .tag, .tag])
        XCTAssertEqual(GitLink.ref(Api.GitRefRecord(refname: "refs/remotes/origin/HEAD", hash: "1", head: false, reference: nil)).ref, nil)

        let commits = [
            GitCommit(hash: head, parents: [root], subject: "Keep the retry queue bounded", body: "",
                      author: "Ivan", email: "ivan@example.com", date: Date(timeIntervalSince1970: 1_760_003_600),
                      refs: [GitRef(name: "main", kind: .branch, current: true),
                             GitRef(name: "v2.4.0", kind: .tag, current: false),
                             GitRef(name: "v1", kind: .tag, current: false),
                             GitRef(name: "feat/webhook", kind: .branch, current: false)]),
            GitCommit(hash: root, parents: [], subject: "Initial billing route", body: "",
                      author: "Ivan", email: "ivan@example.com", date: Date(timeIntervalSince1970: 1_760_000_000),
                      refs: [GitRef(name: "origin/main", kind: .branch, current: false)]),
        ]
        let merged = GitRefs.merge(commits, refs: records)
        XCTAssertEqual(merged[1].refs, [GitRef(name: "origin/main", kind: .remote, current: false)])
        XCTAssertEqual(merged[0].refs.filter(\.current).map(\.name), ["main"])
        // A decoration filter (log.excludeDecoration) left v1 out: for-each-ref puts it back.
        var bare = commits
        bare[0].refs = [GitRef(name: "main", kind: .branch, current: true)]
        XCTAssertEqual(GitRefs.merge(bare, refs: records)[0].refs.map(\.name), ["main", "feat/webhook", "v1", "v2.4.0"],
                       "An annotated tag is placed by the commit it peels to")
    }

    func testMarksFollowTheStatus() {
        let status = GitPorcelain(
            branch: "main",
            head: "8c55745e219a449f587bbd4ad476d0f376670a0d",
            upstream: "origin/main",
            ahead: 1,
            changes: [
                GitChange(path: "CHANGELOG.md", kind: .deleted, area: .unstaged),
                GitChange(path: "logo.png", kind: .modified, area: .unstaged),
                GitChange(path: "new.txt", oldPath: "old.txt", kind: .renamed, area: .staged),
                GitChange(path: "src/lib/db.ts", kind: .modified, area: .unstaged),
                GitChange(path: "src/routes/billing.ts", kind: .modified, area: .staged),
                GitChange(path: "src/routes/billing.ts", kind: .modified, area: .unstaged),
                GitChange(path: "notes.md", kind: .untracked, area: .untracked),
                GitChange(path: "tests/", kind: .untracked, area: .untracked),
            ],
            ignored: ["debug.log", "node_modules/"]
        )
        let marks = GitMarks(status)
        XCTAssertEqual(marks.mark("src/routes/billing.ts", directory: false), "M", "Staged and unstaged: still M")
        XCTAssertEqual(marks.mark("src/lib/db.ts", directory: false), "M")
        XCTAssertEqual(marks.mark("new.txt", directory: false), "R")
        XCTAssertEqual(marks.mark("CHANGELOG.md", directory: false), "D")
        XCTAssertEqual(marks.mark("notes.md", directory: false), "U")
        XCTAssertEqual(marks.mark("tests", directory: true), "U", "A folder the status lists whole")
        XCTAssertEqual(marks.mark("tests/idempotency.test.ts", directory: false), "U", "Inside an untracked folder")
        XCTAssertEqual(marks.mark("node_modules", directory: true), "!")
        XCTAssertEqual(marks.mark("node_modules/x/y.js", directory: false), "!")
        XCTAssertEqual(marks.mark("debug.log", directory: false), "!")
        XCTAssertNil(marks.mark("src", directory: true), "A folder holding changes shows no mark")
        XCTAssertNil(marks.mark("src/routes", directory: true))
        XCTAssertNil(marks.mark("package.json", directory: false))
        let conflict = GitPorcelain(changes: [
            GitChange(path: "moved é.txt", oldPath: "sp ace.txt", kind: .renamed, area: .staged),
            GitChange(path: "a.txt", kind: .conflicted, area: .unstaged),
        ])
        XCTAssertEqual(GitMarks(conflict).mark("a.txt", directory: false), "X")

        // An index addition modified again in the work tree is still new against HEAD; a work tree deletion wins.
        let both = GitPorcelain(changes: [GitChange(path: "a", kind: .added, area: .staged), GitChange(path: "a", kind: .modified, area: .unstaged),
                                          GitChange(path: "b", kind: .modified, area: .staged), GitChange(path: "b", kind: .deleted, area: .unstaged)])
        XCTAssertEqual(GitMarks(both).mark("a", directory: false), "A")
        XCTAssertEqual(GitMarks(both).mark("b", directory: false), "D")
    }

    /// A file whose long name is not ASCII is listed: 100 characters of three UTF-8 bytes each are 300 bytes, within
    /// what macOS names hold (255 UTF-16 units, up to 765 bytes).
    func testALongNonASCIINameIsListed() throws {
        let name = String(repeating: "あ", count: 100)
        XCTAssertEqual(name.utf8.count, 300)
        let entry = Api.FilesEntry(name: Array(name.utf8), kind: .file, size: 1, modified: 0)
        let listing = try FilesLink.listing(Api.FilesListingUpdate(object: 1, listing: .init(entries: [entry])), path: "/fixture", hidden: false)
        XCTAssertEqual(listing.entries.map(\.name), [name])
    }

    /// A listing entry that is no single name (a slash, a NUL, "." or "..", past 1,024 bytes) is left out where a
    /// host's listing is read, and a path of many slashes finds its folder's mark in time linear in its length.
    func testAHostsNamesAreSingleComponentsAndDeepPathsMarkQuickly() {
        for name in ["a/b", "/", "a\0b", ".", "..", "", String(repeating: "x", count: 1_025)] {
            XCTAssertFalse(FilesLink.named(.init(name: Array(name.utf8))), name)
        }
        for name in ["a", ".hidden", "...", "ünïcode ✓", String(repeating: "x", count: 256), String(repeating: "x", count: 1_024)] {
            XCTAssertTrue(FilesLink.named(.init(name: Array(name.utf8))), name)
        }
        let marks = GitMarks(GitPorcelain(changes: [GitChange(path: "vendor/", kind: .untracked, area: .untracked),
                                                    GitChange(path: String(repeating: "q/", count: 3_000), kind: .untracked, area: .untracked)]))
        let deep = "vendor" + String(repeating: "/x", count: 200_000)
        let started = ContinuousClock.now
        XCTAssertEqual(marks.mark(deep, directory: false), "U")
        XCTAssertNil(marks.mark(String(repeating: "y/", count: 200_000), directory: false))
        XCTAssertLessThan(started.duration(to: .now), .seconds(5))
    }
}
