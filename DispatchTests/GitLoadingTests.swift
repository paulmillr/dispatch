import DispatchCore
import Foundation
import Observation
import XCTest
import DispatchWire
@testable import DispatchApp

/// The git data layer against the in-memory host's scripted git: the repository resolved per folder and connection, the
/// status on the files loader's tick only while Files or Changes shows, the marks it puts on every loaded folder, the
/// log's pages and filter, the selections' loads, and no rewrite of a value that did not change.
@MainActor
final class GitLoadingTests: RecordedCase {
    typealias Sleeper = FilesLoadingTests.Sleeper
    typealias Tab = FilesLoadingTests.Tab
    typealias Clock = FilesLoadingTests.Clock
    typealias Redraws = FilesLoadingTests.Redraws

    @MainActor final class Current {
        var source: any FilesSource
        init(_ source: any FilesSource) { self.source = source }
    }

    @MainActor struct Fixture {
        let coordinator: FilesCoordinator
        let session: FilesSession
        let tab: Tab
        let sleeper: Sleeper
        /// The wait before a slow diff shows as loading.
        let delay: Sleeper
        let clock: Clock
        var git: GitLoader { coordinator.git }

        /// Waits until git has nothing in flight and the files loader waits again.
        func idle(file: StaticString = #filePath, line: UInt = #line) async throws {
            try await TestSupport.eventually(file: file, line: line) {
                !git.busy(session.id) && coordinator.loader.waiting(session.id) != nil
            }
        }

        /// The 2 s tick, then quiet.
        func tick(file: StaticString = #filePath, line: UInt = #line) async throws {
            try await TestSupport.eventually(file: file, line: line) { sleeper.pending == 1 }
            clock.now += 2
            sleeper.fire()
            try await TestSupport.eventually(file: file, line: line) { sleeper.pending == 1 }
            try await idle(file: file, line: line)
        }
    }

    private let api = "/Users/ivan/src/api"
    private static let hash = "c28855c0a1b2c3d4e5f60718293a4b5c6d7e8f90"
    private static let parent = "4b1d2a0f9e8d7c6b5a4938271605f4e3d2c1b0a9"
    private static let format = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1f%b%x00"

    /// The F3a working tree: CHANGELOG.md staged, billing.ts and db.ts changed, tests/ new, node_modules/ ignored.
    private static let porcelain = [
        "# branch.oid \(hash)", "# branch.head main", "# branch.upstream origin/main", "# branch.ab +2 -0",
        "1 M. N... 100644 100644 100644 aaaaaaa bbbbbbb CHANGELOG.md",
        "1 .M N... 100644 100644 100644 ccccccc ccccccc src/lib/db.ts",
        "1 .M N... 100644 100644 100644 ddddddd ddddddd src/routes/billing.ts",
        "? tests/", "! node_modules/",
    ].joined(separator: "\0") + "\0"

    private static func record(_ hash: String, parents: [String], subject: String, at: Int, refs: String = "") -> String {
        [hash, parents.joined(separator: " "), "Sam Example", "sam@example.com", String(at), refs, subject, ""]
            .joined(separator: "\u{1F}") + "\0\n"
    }

    private func ok(_ output: String, truncated: Bool = false) -> GitOutput { GitOutput(status: 0, output: output, truncated: truncated) }

    /// What the local helper's git part runs for a history (helper/plugins/git `runs`): its count, then each page counted
    /// from the oldest commit (`--skip`: the commits after it), formatted and raw; `records` newest first.
    private func history(_ source: FakeFilesSource, _ scope: String, _ records: [String], raw: String = "") {
        source.gitAnswers["log --format=%x00 " + scope] = ok(String(repeating: "\0\n", count: records.count))
        for start in stride(from: 0, to: records.count, by: GitLink.page) {
            let end = min(records.count, start + GitLink.page), skip = records.count - end
            let prefix = "log -n \(end - start) --skip=\(skip) "
            source.gitAnswers[prefix + Self.format + " --date=unix " + scope] = ok(records[skip..<(skip + end - start)].joined())
            source.gitAnswers[prefix + "--pretty=raw " + scope] = ok(raw)
        }
    }

    /// The stat the helper reads beside a file's diff (helper/plugins/git `runs`: a commit's file, a working diff).
    private static func stat(_ path: String) -> String { " \(path) | 1 +\n 1 file changed, 1 insertion(+)\n" }

    private static let refs = "for-each-ref --format=%(refname)%09%(objectname)%09%(HEAD)%09%(*objectname) refs/heads refs/remotes refs/tags"
    private static let status = "status --porcelain=v2 --branch -z --ignored=matching --untracked-files=normal"

    private static func diff(_ path: String) -> String {
        "diff --git a/\(path) b/\(path)\nindex 1111111..2222222 100644\n--- a/\(path)\n+++ b/\(path)\n@@ -1 +1,2 @@\n x\n+y\n"
    }

    private func repository(_ source: FakeFilesSource) {
        source.gitAnswers["rev-parse --show-toplevel"] = ok(api + "\n")
        source.gitAnswers["rev-parse --verify HEAD"] = ok(Self.hash + "\n")
        source.gitAnswers[Self.status] = ok(Self.porcelain)
        source.gitAnswers["diff --numstat -z"] = ok("1\t0\tsrc/lib/db.ts\08\t5\tsrc/routes/billing.ts\0")
        source.gitAnswers["diff --cached --numstat -z"] = ok("1\t0\tCHANGELOG.md\0")
        source.gitAnswers[Self.refs] = ok("refs/heads/main\t\(Self.hash)\t*\t\nrefs/remotes/origin/main\t\(Self.parent)\t \t\n")
        history(source, "HEAD", [Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)])
        // The uncommitted row picks its first change when it opens.
        source.gitAnswers["diff --cached -U3 -- CHANGELOG.md"] = ok(Self.diff("CHANGELOG.md"))
        source.gitAnswers["diff --cached --stat -- CHANGELOG.md"] = ok(Self.stat("CHANGELOG.md"))
        // Above the repository git finds none.
        source.gitAnswers["/Users/ivan rev-parse --show-toplevel"] =
            GitOutput(status: 128, output: "fatal: not a git repository (or any of the parent directories): .git\n", truncated: false)
    }

    private func fixture(_ source: any FilesSource, directory: String?, visible: Bool = true,
                         preferences: @escaping @MainActor () -> FilesLoader.Preferences = { .init() },
                         resolve: (@MainActor (UUID, Date?) -> FilesAvailability)? = nil) -> Fixture {
        let coordinator = FilesCoordinator { nil }
        let tab = Tab(directory), sleeper = Sleeper(), delay = Sleeper(), clock = Clock()
        let session = coordinator.session(for: System.uuid())
        session.visible = visible
        session.presented = true
        coordinator.loader.environment = FilesLoader.Environment(
            resolve: resolve ?? { _, _ in .available(source) },
            directory: { _ in tab.directory },
            track: { _ in },
            preferences: preferences,
            sleep: { try await sleeper.sleep($0) },
            now: { clock.now })
        coordinator.git.environment = GitLoader.Environment(sleep: { try await delay.sleep($0) }, now: { clock.now })
        coordinator.observe(session)
        return Fixture(coordinator: coordinator, session: session, tab: tab, sleeper: sleeper, delay: delay, clock: clock)
    }

    private func calls(_ source: FakeFilesSource, _ command: String) -> [String] {
        source.gitCalls.filter { $0.contains(" " + command + " ") || $0.hasSuffix(" " + command) }
    }

    /// The F3a working tree as a real repository: main two commits ahead of origin/main, its newest "Make webhook retries
    /// idempotent" (billing.ts changed, CHANGELOG.md added); then CHANGELOG.md staged (+1), db.ts (+1 -0) and billing.ts
    /// (+8 -5) changed, tests/ new and node_modules/ ignored. Fixed author and dates: the same hashes in every run.
    private func working() async throws -> GitRepo {
        let repo = try await GitRepo.make()
        func lines(_ names: [String]) -> String { names.map { "export const \($0) = 1\n" }.joined() }
        let base = (1...10).map { "billing\($0)" }
        let committed = Array(base[0..<2]) + (1...8).map { "retry\($0)" } + Array(base[7...])
        let changed = (1...8).map { "webhook\($0)" } + Array(committed[5...])
        for (file, text) in [("src/lib/db.ts", "export const db = {}\n"), ("src/routes/billing.ts", lines(base)),
                             (".gitignore", "node_modules\n")] {
            try await repo.write(file, text)
        }
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Start the billing service", at: 1_759_000_000)
        try await repo.git("update-ref", "refs/remotes/origin/main", "HEAD")
        try await repo.git("config", "remote.origin.url", "https://example.com/api.git")
        try await repo.git("config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
        try await repo.git("config", "branch.main.remote", "origin")
        try await repo.git("config", "branch.main.merge", "refs/heads/main")
        try await repo.write("README.md", "# api\n")
        try await repo.git("add", "README.md")
        try await repo.git("commit", "-q", "-m", "Describe the service", at: 1_759_500_000)
        try await repo.write("src/routes/billing.ts", lines(committed))
        try await repo.write("CHANGELOG.md", "# Changelog\n")
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Make webhook retries idempotent", at: 1_760_000_000)
        try await repo.write("CHANGELOG.md", "# Changelog\n## 2.4.0\n")
        try await repo.git("add", "CHANGELOG.md")
        try await repo.write("src/lib/db.ts", "export const db = {}\nexport const pool = 1\n")
        try await repo.write("src/routes/billing.ts", lines(changed))
        try await repo.write("tests/idempotency.test.ts", "test('idempotent', () => {})\n")
        try await repo.write("node_modules/left-pad/index.js", "module.exports = (s) => s\n")
        return repo
    }

    /// This Mac's helper as another connection's source would be: a cache entry of its own.
    private func connection(_ label: String? = nil) -> HelperFilesSource {
        HelperFilesSource(endpoint: .local, home: System.home.path, hostLabel: label)
    }

    /// What the app asked its helpers, picked from each command: what the app asks, live or replayed.
    private func asked(_ pick: (Api.Command) -> String?) -> [String] { AppHelper.asked.withLock { $0 }.compactMap { pick($0.command) } }

    /// The git items the app asked for (git.open), by kind, in order.
    private func items() -> [String] {
        asked { command in
            guard case .git(.open(let open)) = command else { return nil }
            return String(String(describing: open.key.item).prefix(while: { $0 != "(" }))
        }
    }

    /// The folders the app asked its helper about for `item` (git.open), in order.
    private func asks(_ item: String) -> [String] {
        asked { command in
            guard case .git(.open(let open)) = command, String(describing: open.key.item).prefix(while: { $0 != "(" }) == item else { return nil }
            return String(decoding: open.key.root, as: UTF8.self)
        }
    }

    /// The files the app read through its helper (files.read), in order.
    private func reads() -> [String] {
        asked { command in
            guard case .files(.read(let read)) = command else { return nil }
            return String(decoding: read.path, as: UTF8.self)
        }
    }

    // MARK: Repository

    func testRepositoryResolvesPerFolderAndConnectionAndIsCached() async throws {
        let repo = try await working(), api = repo.path, outside = repo.root.deletingLastPathComponent().path
        let first = connection("homelab"), again = connection("homelab")
        let current = Current(first)
        let f = fixture(first, directory: api, resolve: { _, _ in .available(current.source) })
        try await TestSupport.eventually { f.session.git == .repository(GitRepository(root: api)) }
        try await f.idle()
        XCTAssertEqual(asks("repository"), [api])
        XCTAssertEqual(f.git.cached(first, api), .repository(GitRepository(root: api)))

        // A folder inside the repository resolves again without the state ever leaving `.repository`.
        let changes = Redraws()
        withObservationTracking { _ = f.session.git } onChange: { changes.mark() }
        f.tab.directory = api + "/src"
        try await TestSupport.eventually { asks("repository").count == 2 }
        try await f.idle()
        f.tab.directory = api
        try await f.idle()
        XCTAssertEqual(asks("repository").count, 2, "Each folder is asked once")
        XCTAssertFalse(changes.marked, "Moving inside the repository never rewrites the git state")

        // Outside any repository: no segments, no status, no marks.
        f.tab.directory = outside
        try await TestSupport.eventually { f.session.git == GitState.none }
        XCTAssertNil(f.session.status)
        try await f.idle()

        // The same host's new connection is another source: what the old one knew is not reused.
        let asked = asks("repository").count
        f.tab.directory = api
        current.source = again
        try await f.tick()
        try await TestSupport.eventually { asks("repository").count == asked + 1 && f.session.git.repository != nil }
        XCTAssertNil(f.git.cached(again, outside))
    }

    func testANewRepositoryIsFoundAfterAPromptAndAHiddenTabResolvesNothing() async throws {
        let folder = System.temporary.appendingPathComponent(System.uuid().uuidString).appendingPathComponent("api")
        try await System.directory(folder)
        let f = fixture(connection(), directory: folder.path, visible: false)
        try await TestSupport.eventually { f.coordinator.loader.waiting(f.session.id) == .change }
        XCTAssertEqual(asks("repository"), [], "A tab that never showed files runs no git")
        XCTAssertEqual(f.session.git, .loading)

        f.session.visible = true
        try await TestSupport.eventually { f.session.git == GitState.none }
        try await f.tick()
        XCTAssertEqual(asks("repository").count, 1, "Outside a repository the tick asks nothing")

        // `git init` in the shell: its prompt asks again.
        try await GitRepo(root: folder).git("init", "-q", "-b", "main")
        f.clock.now += 1
        f.coordinator.shellPromptedNow(f.session.id)
        try await TestSupport.eventually { f.session.git.repository != nil && f.session.status != nil }
    }

    /// A host without git (its helper finds none on its PATH: /bin holds none) says so, and nothing asks it again.
    func testUnavailableGitStopsAsking() async throws {
        let repo = try await GitRepo.make()
        let restore = await TestSupport.helper(environment: ["PATH": "/bin"])
        addTeardownBlock { try await AppReplay.retire { await restore() } }
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.git == .unavailable("git is not installed on this host") }
        try await f.idle()
        let asked = items().count
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(items().count, asked, "Nothing asks git on a tab whose git is unavailable")
    }

    /// git failing after the repository is found (a lock, a corrupt index) is said in place of a spinner; the reads
    /// back off a tick more after each failure, ⌘R asks at once, and an answer clears the error.
    func testAFailedStatusSaysWhyAndBacksOff() async throws {
        let source = FakeFilesSource.mockupAPI()
        repository(source)
        source.gitAnswers[Self.status] = GitOutput(status: 128, output: "fatal: index file corrupt\n", truncated: false)
        let f = fixture(source, directory: api)
        try await TestSupport.eventually { f.session.statusError == "fatal: index file corrupt" }
        XCTAssertNil(f.session.status)
        try await f.idle()
        let failed = calls(source, "status").count
        try await f.tick()
        XCTAssertEqual(calls(source, "status").count, failed, "one tick skipped after the first failure")
        try await f.tick()
        XCTAssertEqual(calls(source, "status").count, failed + 1, "then read again")
        try await f.tick()
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(calls(source, "status").count, failed + 1, "three skipped after the second")

        source.gitAnswers[Self.status] = ok(Self.porcelain)
        f.coordinator.refreshNow(f.session.id)
        try await TestSupport.eventually { f.session.status != nil }
        XCTAssertNil(f.session.statusError)
        try await f.idle()
        let read = calls(source, "status").count
        try await f.tick()
        XCTAssertEqual(calls(source, "status").count, read + 1, "every tick again once it reads")
    }

    // MARK: Status and marks

    /// Files and Commits read the status on the tick.
    func testStatusRefreshesOnTheTickWhileFilesOrCommitsShows() async throws {
        let repo = try await working()
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        let status = try XCTUnwrap(f.session.status)
        XCTAssertEqual(status.branch, "main")
        let head = try await repo.git("rev-parse", "HEAD")
        XCTAssertEqual(status.head, String(head.prefix(7)))
        XCTAssertEqual(status.ahead, 2)
        XCTAssertEqual(status.changes(in: .staged).map(\.path), ["CHANGELOG.md"])
        XCTAssertEqual(status.changes(in: .unstaged).map { "\($0.path) +\($0.additions ?? -1) -\($0.deletions ?? -1)" },
                       ["src/lib/db.ts +1 -0", "src/routes/billing.ts +8 -5"])
        XCTAssertEqual(status.changes(in: .untracked).map(\.path), ["tests/"])
        XCTAssertEqual(status.additions, 10)
        XCTAssertEqual(status.deletions, 5)
        XCTAssertEqual(asks("status").count, 1)

        try await f.tick()
        XCTAssertEqual(asks("status").count, 2, "The Files tab reads the status every 2 s")

        // Commits reads it on entry and on the tick: its uncommitted row and the branch's ahead and behind show it.
        f.session.tab = .commits
        try await TestSupport.eventually { asks("status").count == 3 }
        try await f.idle()
        XCTAssertEqual(asks("status").count, 3)
        try await f.tick()
        XCTAssertEqual(asks("status").count, 4, "Commits reads the status on the tick too")
        let before = asks("status").count
        f.session.tab = .files
        try await TestSupport.eventually { asks("status").count == before + 1 }
        try await f.idle()

        f.session.visible = false
        try await TestSupport.eventually { f.coordinator.loader.waiting(f.session.id) == .change }
        f.coordinator.shellPromptedNow(f.session.id)
        f.coordinator.refreshNow(f.session.id)
        try await f.idle()
        XCTAssertEqual(asks("status").count, before + 1, "Hidden, nothing runs")

        f.session.visible = true
        try await TestSupport.eventually { asks("status").count == before + 2 }
        try await f.idle()
        f.clock.now += 1
        f.coordinator.shellPromptedNow(f.session.id)
        try await TestSupport.eventually { asks("status").count == before + 3 }
    }

    /// Files reads the status, never the log; Commits reads the log on entry.
    func testOnlyCommitsReadsTheLog() async throws {
        let repo = try await working(), api = repo.path
        let f = fixture(connection(), directory: api)
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        XCTAssertEqual(asks("status").count, 1)
        XCTAssertTrue(asks("page").isEmpty && asks("count").isEmpty, "Files reads no log")
        try await f.tick()
        XCTAssertEqual(asks("status").count, 2)
        XCTAssertTrue(asks("page").isEmpty && asks("count").isEmpty, "not on the tick either")
        XCTAssertNil(f.session.log)

        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log != nil }
        XCTAssertGreaterThan(asks("page").count, 0, "Commits reads the log")
    }

    func testStatusChangesLeaveTheFilesListingsAlone() async throws {
        let repo = try await working(), api = repo.path
        let f = fixture(connection(), directory: api)
        f.session.expanded = [api + "/src", api + "/src/routes"]
        try await TestSupport.eventually { f.session.status != nil && f.session.listings[api + "/src/routes"]?.listing != nil }
        try await f.idle()
        let listings = f.session.listings.mapValues(\.listing)
        let redraws = Redraws()
        withObservationTracking { _ = f.session.listings } onChange: { redraws.mark() }

        // billing.ts is committed: the status hears of it, the Files tab shows nothing of git.
        try await repo.git("commit", "-q", "-m", "Retry billing webhooks", "--", "src/routes/billing.ts", at: 1_760_100_000)
        try await f.tick()
        XCTAssertFalse(f.session.status?.changes.contains { $0.path == "src/routes/billing.ts" } ?? true)
        XCTAssertFalse(redraws.marked, "a new status rewrites no listing")
        XCTAssertEqual(f.session.listings.mapValues(\.listing), listings)
    }

    func testUnchangedStatusIsNotRewritten() async throws {
        let repo = try await working(), api = repo.path
        let f = fixture(connection(), directory: api)
        try await TestSupport.eventually { f.session.status != nil && f.session.listings[api]?.listing != nil }
        try await f.idle()
        let loadedAt = f.session.status?.loadedAt
        let redraws = Redraws()
        withObservationTracking {
            _ = f.session.status
            _ = f.session.listings
            _ = f.session.git
        } onChange: { redraws.mark() }
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(asks("status").count, 3)
        XCTAssertFalse(redraws.marked, "An identical status and the listings are left alone")
        XCTAssertEqual(f.session.status?.loadedAt, loadedAt)
    }

    func testUntrackedFilesCountTheirLines() async throws {
        let repo = try await working(), api = repo.path
        try await repo.write("notes.md", "one\ntwo\nthree\n")
        let f = fixture(connection(), directory: api)
        try await TestSupport.eventually { f.session.status?.changes.contains { $0.path == "notes.md" } == true }
        try await f.idle()
        let notes = try XCTUnwrap(f.session.status?.changes.first { $0.path == "notes.md" })
        XCTAssertEqual(notes.additions, 3)
        XCTAssertEqual(notes.deletions, 0)
        try await f.tick()
        XCTAssertEqual(reads().filter { $0 == api + "/notes.md" }.count, 1, "An unchanged file is counted once")

        try await repo.write("notes.md", "one\ntwo\nthree\nfour\n")
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(f.session.status?.changes.first { $0.path == "notes.md" }?.additions, 4,
                       "Its listing shows it changed: counted again")
    }

    // MARK: Log

    /// A repository whose main has `count` commits on top of "Initial billing route", newest first "Commit 0" (Sam Example's
    /// every other one, from the newest), origin/main one behind; written in one fast-import (one recorded run).
    private func long(_ count: Int) async throws -> GitRepo {
        let repo = try await GitRepo.make()
        var stream = ""
        func commit(_ mark: Int, _ subject: String, at: Int, by who: String, from: Int?) {
            let body = subject + "\n"
            stream += "commit refs/heads/main\nmark :\(mark)\nauthor \(who) \(at) +0000\ncommitter \(who) \(at) +0000\n"
            stream += "data \(body.utf8.count)\n\(body)" + (from.map { "from :\($0)\n" } ?? "")
            stream += "M 644 inline log.txt\ndata \(body.utf8.count)\n\(body)\n"
        }
        commit(1, "Initial billing route", at: 1_759_000_000, by: "Alex Other <alex@example.com>", from: nil)
        for index in (0..<count).reversed() {
            let mark = count - index + 1
            commit(mark, "Commit \(index)", at: 1_760_000_000 - index * 60,
                   by: index % 2 == 0 ? "Sam Example <sam@example.com>" : "Alex Other <alex@example.com>", from: mark - 1)
        }
        stream += "reset refs/remotes/origin/main\nfrom :\(count)\n\n"
        let file = repo.root.deletingLastPathComponent().appendingPathComponent("history.fi")
        try await System.write(Data(stream.utf8), to: file)
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", "git -C \"$0\" fast-import --quiet < \"$1\" && git -C \"$0\" checkout -q main", repo.path, file.path]
        process.environment = ["HOME": System.home.path, "PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1"]
        process.standardError = FileHandle.nullDevice
        guard try await System.run(process).status == 0 else { throw POSIXError(.EIO) }
        return repo
    }

    func testLogLoadsByPageWithRefsAndMergesTheFilter() async throws {
        let repo = try await long(200), api = repo.path
        let f = fixture(connection(), directory: api)
        try await TestSupport.eventually { f.session.git.repository != nil }
        XCTAssertNil(f.session.log, "The log waits for the Commits tab")
        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log?.commits.count == 200 }
        try await f.idle()
        let log = try XCTUnwrap(f.session.log)
        XCTAssertFalse(log.exhausted)
        XCTAssertEqual(log.scope, .branch)
        XCTAssertEqual(log.commits[0].refs, [GitRef(name: "main", kind: .branch, current: true)])
        XCTAssertEqual(log.commits[1].refs, [GitRef(name: "origin/main", kind: .remote, current: false)], "for-each-ref says it is remote")

        // The view asks for more near the end.
        f.session.logWanted = 400
        try await TestSupport.eventually { f.session.log?.exhausted == true }
        XCTAssertEqual(f.session.log?.commits.count, 201)
        XCTAssertEqual(f.session.log?.commits.last?.subject, "Initial billing route")

        // The refs did not move: the tick reads them and nothing else, and the log is not rewritten.
        try await f.idle()
        let logs = asks("page").count + asks("count").count, refs = asks("branches").count
        let redraws = Redraws()
        withObservationTracking { _ = f.session.log } onChange: { redraws.mark() }
        try await f.tick()
        XCTAssertEqual(asks("page").count + asks("count").count, logs)
        XCTAssertEqual(asks("branches").count, refs + 1)
        XCTAssertFalse(redraws.marked)

        // A filter runs against messages and authors and merges them by hash, newest first.
        f.session.logScope = .all
        f.session.logFilter = "sam"
        try await TestSupport.eventually { f.session.log?.filter == "sam" }
        XCTAssertEqual(f.session.log?.commits.map(\.subject), (0..<200).filter { $0 % 2 == 0 }.map { "Commit \($0)" })
        XCTAssertEqual(f.session.log?.scope, .all)
        XCTAssertEqual(f.session.log?.exhausted, true)
    }

    /// Coming to Commits, the log's reads go ahead of the status read the tab also wants: the helper runs a host's git
    /// two at a time, and a status of a large tree would hold the log back for seconds.
    func testCommitsReadsTheLogBeforeTheStatus() async throws {
        let repo = try await working()
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        let before = items().count
        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log != nil }
        try await f.idle()
        let after = Array(items()[before...])
        let log = try XCTUnwrap(after.firstIndex(of: "page"), "\(after)")
        let status = try XCTUnwrap(after.firstIndex(of: "status"), "the status follows: \(after)")
        XCTAssertLessThan(log, status, "\(after)")
        XCTAssertLessThan(after.firstIndex(of: "branches") ?? .max, log)
    }

    /// The log marks signed commits from their raw headers; selecting one checks it once, with the verdict kept by hash.
    func testSignedCommitsAreMarkedAndTheSelectedOneChecked() async throws {
        let source = FakeFilesSource.mockupAPI()
        repository(source)
        // Paged from HEAD's commit (the tip), as 0.1.9's case keys it.
        history(source, Self.hash, [Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)], raw:
            "commit \(Self.hash)\ntree 1111111111111111111111111111111111111111\nparent \(Self.parent)\n"
            + "gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEz\n -----END PGP SIGNATURE-----\n\n    Make webhook retries idempotent\n")
        source.gitAnswers["show --numstat -z \(Self.format) \(Self.hash)"] = ok(
            Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)
                .dropLast() + "\0\n1\t0\tCHANGELOG.md\0")
        source.gitAnswers["show --name-status -z \(Self.format) \(Self.hash)"] = ok(
            Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)
                .dropLast() + "\0\nM\0CHANGELOG.md\0")
        source.gitAnswers["show --format= -U3 \(Self.hash) -- CHANGELOG.md"] = ok(Self.diff("CHANGELOG.md"))
        source.gitAnswers["show --stat --format= \(Self.hash) -- CHANGELOG.md"] = ok(Self.stat("CHANGELOG.md"))
        // As gpg says a good signature: GOODSIG, then VALIDSIG (fingerprint, signature date and time, expiry, version,
        // reserved, RSA, SHA-512, class 00, primary key's fingerprint), then the trust; a good verdict needs both.
        source.gitAnswers["verify-commit --raw \(Self.hash)"] = ok(
            "[GNUPG:] GOODSIG 0123456789ABCDEF Sam Example <sam@example.com>\n"
            + "[GNUPG:] VALIDSIG 89ABCDEF0123456789ABCDEF0123456789ABCDEF 2025-10-09 1760000000 0 4 0 1 10 00 89ABCDEF0123456789ABCDEF0123456789ABCDEF\n"
            + "[GNUPG:] TRUST_ULTIMATE 0 pgp\n")
        let f = fixture(source, directory: api)
        try await TestSupport.eventually { f.session.status != nil }
        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log != nil }
        XCTAssertEqual(f.session.log?.commits.first?.signature, .gpg)
        XCTAssertTrue(calls(source, "verify-commit").isEmpty, "nothing is checked until a commit is selected")
        f.session.selectedCommit = Self.hash
        try await TestSupport.eventually { f.session.signatureChecks[Self.hash] != nil }
        XCTAssertEqual(f.session.signatureChecks[Self.hash]?.verdict, .good(certified: true))
        try await f.idle()
        try await f.tick()
        XCTAssertEqual(calls(source, "verify-commit").count, 1, "a verdict is kept, not asked again")
    }

    /// Settings › Features › Git off: the git tabs and marks go and nothing more is asked of git until it is on again.
    @MainActor final class Switch { var on = true }

    func testGitTurnedOffAsksNothingAndLeavesFilesOnly() async throws {
        let repo = try await working(), api = repo.path
        let git = Switch()
        let f = fixture(connection(), directory: api, preferences: { FilesLoader.Preferences(git: git.on) })
        try await TestSupport.eventually { f.session.status != nil }
        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log != nil }
        try await f.idle()

        git.on = false
        try await f.tick()
        XCTAssertEqual(f.session.git, .off)
        XCTAssertEqual(f.session.tab, .files, "the git tabs go with git")
        XCTAssertFalse(f.session.showsGitTabs)
        XCTAssertNil(f.session.status)
        XCTAssertNil(f.session.log)
        let asked = items().count
        try await f.tick()
        XCTAssertEqual(items().count, asked, "nothing is asked while git is off")

        git.on = true
        try await f.tick()
        try await TestSupport.eventually { f.session.git == .repository(GitRepository(root: api)) && f.session.status != nil }
    }

    // MARK: Selections

    func testTheUncommittedRowAndCommitsLoadTheirDiffsAndDetail() async throws {
        let repo = try await working(), api = repo.path
        let hash = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        let f = fixture(connection(), directory: api)
        try await TestSupport.eventually { f.session.status != nil }
        f.session.tab = .commits
        f.session.selectedCommit = FilesSession.uncommitted
        f.session.changesSelection = "unstaged:src/routes/billing.ts"
        f.session.fileOpened = true
        try await TestSupport.eventually { f.session.changesDiff?.diff != nil }
        XCTAssertEqual(f.session.changesDiff?.key, "unstaged:src/routes/billing.ts")
        XCTAssertEqual(f.session.changesDiff?.diff?.path, "src/routes/billing.ts")
        XCTAssertFalse(f.session.changesDiff?.loading ?? true)
        try await f.idle()

        // The same counts on the next tick: the diff is not read again.
        let diffs = asks("change").count
        try await f.tick()
        XCTAssertEqual(asks("change").count, diffs)

        // A pick the status does not list falls to the first change, and its file is no longer open.
        f.session.changesSelection = "staged:gone.ts"
        try await TestSupport.eventually { f.session.changesSelection == "staged:CHANGELOG.md" && f.session.changesDiff == nil }
        XCTAssertFalse(f.session.fileOpened)
        XCTAssertNil(f.session.commitDetail, "the uncommitted row has no commit to read")

        f.session.selectedCommit = hash
        try await TestSupport.eventually { f.session.commitDetail != nil }
        let detail = try XCTUnwrap(f.session.commitDetail)
        XCTAssertEqual(detail.commit.subject, "Make webhook retries idempotent")
        XCTAssertEqual(detail.files.map(\.path), ["CHANGELOG.md", "src/routes/billing.ts"])
        XCTAssertEqual(detail.files.map(\.kind), [.added, .modified])
        XCTAssertEqual(detail.commit.refs, [GitRef(name: "main", kind: .branch, current: true)])
        f.session.commitFile = "src/routes/billing.ts"
        try await TestSupport.eventually { f.session.commitDiff?.diff != nil }
        XCTAssertEqual(f.session.commitDiff?.key, hash + ":src/routes/billing.ts")

        // Source shows the file as the commit left it.
        let queries = GitQueries(source: connection(), root: api)
        let text = try await queries.commitSource(detail.commit, path: "src/routes/billing.ts", oldPath: nil)
        let left = try await repo.git("show", hash + ":src/routes/billing.ts")
        XCTAssertEqual(text, left)

        f.session.selectedCommit = nil
        try await TestSupport.eventually { f.session.commitDetail == nil && f.session.commitDiff == nil }

        // Once everything is committed the row goes, and its selection moves to the log's first commit.
        f.session.selectedCommit = FilesSession.uncommitted
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Commit the rest", at: 1_760_100_000)
        let rest = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        try await f.tick()
        try await TestSupport.eventually(diagnostic: "selected \(String(describing: f.session.selectedCommit))") {
            f.session.logUncommitted == 0 && f.session.selectedCommit == rest
        }
    }

    func testASlowUncommittedDiffShowsLoadingOnlyAfterTheDelay() async throws {
        let source = FakeFilesSource.mockupAPI()
        repository(source)
        // Commits pages its log from HEAD's commit.
        history(source, Self.hash, [Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)])
        source.file(api + "/notes.md", "one\n")
        source.file(api + "/todo.md", "two\n")
        source.gitAnswers[Self.status] = ok(Self.porcelain + "? notes.md\0? todo.md\0")
        let f = fixture(source, directory: api)
        f.session.tab = .commits
        f.session.selectedCommit = FilesSession.uncommitted
        try await TestSupport.eventually { f.session.status?.changes.count == 6 }
        try await f.idle()
        f.session.changesSelection = "untracked:notes.md"
        f.session.fileOpened = true
        try await TestSupport.eventually { f.session.changesDiff?.diff?.path == "notes.md" }
        XCTAssertTrue(f.session.changesDiff?.diff?.text.hasSuffix("@@ -0,0 +1 @@\n+one\n") == true)

        source.hangs = ["read " + api + "/todo.md"]
        f.session.changesSelection = "untracked:todo.md"
        try await TestSupport.eventually { f.delay.pending == 1 }
        XCTAssertEqual(f.session.changesDiff?.key, "untracked:notes.md", "The last diff stays while the next one may still answer")
        f.delay.fire()
        try await TestSupport.eventually { f.session.changesDiff == GitDiffState(key: "untracked:todo.md", loading: true) }

        source.hangs = []
        f.session.changesSelection = "untracked:notes.md"
        try await TestSupport.eventually { f.session.changesDiff?.diff?.path == "notes.md" }
        XCTAssertFalse(f.session.changesDiff?.loading ?? true)
    }

    // MARK: Review fixes

    func testUntrackedCountsAreBoundedPerFileAndPerReadAndKeptAcrossPrompts() async throws {
        let repo = try await working(), api = repo.path
        // Twenty files of 250,000 bytes (5 MB, over one read's 4 MiB), one of 300,000 (over the 256 KiB a count reads).
        let parts = (0..<20).map { String(format: "part-%02d.txt", $0) }
        for part in parts { try await repo.write(part, String(repeating: "x\n", count: 125_000)) }
        try await repo.write("big.log", String(repeating: "y\n", count: 150_000))
        let f = fixture(connection(), directory: api)
        func change(_ path: String) -> GitChange? { f.session.status?.changes.first { $0.path == path } }
        func counted() -> Int { parts.filter { change($0)?.additions != nil }.count }
        func read(_ path: String) -> Int { reads().filter { $0 == api + "/" + path }.count }
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        XCTAssertGreaterThan(counted(), 0)
        XCTAssertLessThan(counted(), 20, "One status read counts at most 4 MiB")
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(counted(), 20, "The files left over are counted on the next reads")
        XCTAssertEqual(change("part-00.txt")?.additions, 125_000)
        XCTAssertNil(change("big.log")?.additions, "Too big to count")
        XCTAssertLessThanOrEqual(read("big.log"), 1, "Read at most once, before its listing gave its size")
        XCTAssertEqual(parts.map(read), Array(repeating: 1, count: 20), "Each file is read for its count once")

        // A prompt reads the status again, not the files whose stamps did not change.
        f.clock.now += 1
        let statuses = asks("status").count
        f.coordinator.shellPromptedNow(f.session.id)
        try await TestSupport.eventually { asks("status").count > statuses }
        try await f.idle()
        XCTAssertEqual(parts.map(read), Array(repeating: 1, count: 20))
        XCTAssertEqual(counted(), 20)
    }

    func testATruncatedStatusSaysSo() async throws {
        // More untracked names than one status read carries (the helper's 8 MiB): 50,000 names of about 200 bytes (some 10 MB), made
        // in one recorded run.
        let repo = try await working()
        let name = String(repeating: "n", count: 190)
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", "cd \"$0\" && i=0; while [ $i -lt 50000 ]; do : > \"$1-$i\"; i=$((i+1)); done", repo.path, name]
        guard try await System.run(process).status == 0 else { throw POSIXError(.EIO) }
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually(timeout: .seconds(60)) { f.session.status != nil }
        let status = try XCTUnwrap(f.session.status)
        XCTAssertEqual(status.truncated, true)
        XCTAssertEqual(status.changes.filter { $0.area != .untracked }.map(\.path), ["CHANGELOG.md", "src/lib/db.ts", "src/routes/billing.ts"],
                       "The entries before the cut")
        let untracked = status.changes.filter { $0.area == .untracked }.count
        XCTAssertTrue((1..<50_000).contains(untracked), "Cut inside the untracked names: \(untracked)")
    }

    func testBinariesShowTheirSizesWithoutASelection() async throws {
        let repo = try await working()
        try await System.write(Data([0, 1, 2, 3, 4, 5]), to: repo.root.appendingPathComponent("logo.png"))
        try await repo.git("add", "logo.png")
        try await repo.git("commit", "-q", "-m", "Add the logo", "--", "logo.png", at: 1_760_050_000)
        try await System.write(Data([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), to: repo.root.appendingPathComponent("logo.png"))
        try await System.write(Data([0x89, 0, 1]), to: repo.root.appendingPathComponent("icon.bin"))
        let f = fixture(connection(), directory: repo.path)
        func change(_ id: String) -> GitChange? { f.session.status?.changes.first { $0.id == id } }
        try await TestSupport.eventually { change("unstaged:logo.png")?.newSize != nil && change("untracked:icon.bin")?.binary == true }
        XCTAssertEqual(change("unstaged:logo.png")?.oldSize, 6)
        XCTAssertEqual(change("unstaged:logo.png")?.newSize, 11)
        XCTAssertEqual(change("untracked:icon.bin")?.newSize, 3, "An untracked binary's size is the file's")
        XCTAssertNil(change("untracked:icon.bin")?.oldSize)
        try await f.idle()
        let stats = asks("change").count
        try await f.tick()
        try await f.tick()
        XCTAssertEqual(asks("change").count, stats, "Asked once while nothing changed")

        // A prompt may follow `git add`: asked again.
        f.clock.now += 1
        f.coordinator.shellPromptedNow(f.session.id)
        try await TestSupport.eventually { asks("change").count == stats + 1 }
        try await f.idle()
        XCTAssertEqual(change("unstaged:logo.png")?.newSize, 11)
    }

    func testTheLoaderKeepsTheUncommittedPickOnTheSameChange() async throws {
        let repo = try await working()
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        XCTAssertNil(f.session.changesSelection, "Off the uncommitted row nothing is picked")
        f.session.tab = .commits
        f.session.selectedCommit = FilesSession.uncommitted
        f.session.changesSelection = "unstaged:src/lib/db.ts"
        f.session.fileOpened = true
        try await TestSupport.eventually { f.session.changesDiff?.key == "unstaged:src/lib/db.ts" }

        // `git add src/lib/db.ts`: the same path, now staged.
        try await repo.git("add", "src/lib/db.ts")
        try await f.tick()
        XCTAssertEqual(f.session.changesSelection, "staged:src/lib/db.ts")
        try await TestSupport.eventually { f.session.changesDiff?.key == "staged:src/lib/db.ts" }

        // Committed: the change now where it was (second in the list) is picked.
        try await repo.git("commit", "-q", "-m", "Pool connections", "--", "src/lib/db.ts", at: 1_760_050_000)
        try await f.tick()
        XCTAssertEqual(f.session.changesSelection, "unstaged:src/routes/billing.ts")

        // Everything committed: nothing to pick, and the row's selection moves to the commit just made.
        try await repo.git("add", "-A")
        try await repo.git("commit", "-q", "-m", "Ship 2.4.0", at: 1_760_060_000)
        let shipped = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        try await f.tick()
        XCTAssertNil(f.session.changesSelection)
        try await TestSupport.eventually { f.session.changesDiff == nil }
        try await TestSupport.eventually(diagnostic: "selected \(String(describing: f.session.selectedCommit))") {
            f.session.selectedCommit == shipped
        }
    }

    func testAFailedDetailOrDiffShowsWhyAndIsAskedAgainOnTheTick() async throws {
        // A commit made elsewhere: this repository has no such object until it is fetched.
        let repo = try await working(), elsewhere = try await working()
        try await elsewhere.write("src/routes/billing.ts", "export const billing = 3\n")
        try await elsewhere.git("commit", "-q", "-a", "-m", "Retry billing webhooks", at: 1_760_070_000)
        let hash = try await elsewhere.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.git.repository != nil }
        f.session.tab = .commits
        f.session.selectedCommit = hash
        try await TestSupport.eventually { f.session.commitDetailError == "fatal: bad object \(hash)" }
        try await f.idle()
        XCTAssertNil(f.session.commitDetail)
        let asked = asks("commit").count
        try await f.idle()
        XCTAssertEqual(asks("commit").count, asked, "Not asked again before the tick")

        // The detail pane's "Try again" is ⌘R: it asks again at once.
        try await repo.git("-c", "fetch.unpackLimit=100000", "fetch", "-q", elsewhere.path, "main")
        f.coordinator.refreshNow(f.session.id)
        try await TestSupport.eventually { f.session.commitDetail != nil }
        XCTAssertNil(f.session.commitDetailError)

        // A failed file diff shows its error until the tick reads it again: the commit's file is unreadable (its object
        // is gone), then readable again.
        let blob = try await repo.git("rev-parse", hash + ":src/routes/billing.ts").trimmingCharacters(in: .newlines)
        let object = repo.root.appendingPathComponent(".git/objects/" + blob.prefix(2) + "/" + blob.dropFirst(2))
        let aside = repo.root.deletingLastPathComponent().appendingPathComponent(blob)
        try await System.move(object, to: aside)
        f.session.commitFile = "src/routes/billing.ts"
        try await TestSupport.eventually { f.session.commitDiff == GitDiffState(key: hash + ":src/routes/billing.ts", error: "fatal: unable to read \(blob)") }
        try await f.idle()
        try await System.move(aside, to: object)
        try await f.tick()
        try await TestSupport.eventually { f.session.commitDiff?.diff?.path == "src/routes/billing.ts" }
        XCTAssertNil(f.session.commitDiff?.error)

        // ⌘R asks again for a failed file diff too.
        try await System.move(object, to: aside)
        f.session.commitFile = nil
        try await TestSupport.eventually { f.session.commitDiff == nil }
        f.session.commitFile = "src/routes/billing.ts"
        try await TestSupport.eventually { f.session.commitDiff?.error == "fatal: unable to read \(blob)" }
        try await f.idle()
        try await System.move(aside, to: object)
        f.coordinator.refreshNow(f.session.id)
        try await TestSupport.eventually { f.session.commitDiff?.diff?.path == "src/routes/billing.ts" }

        // Another commit's error is not the next one's.
        let missing = String(repeating: "e", count: 40)
        f.session.commitFile = nil
        f.session.selectedCommit = missing
        try await TestSupport.eventually { f.session.commitDetailError != nil }
        let parent = try await repo.git("rev-parse", "HEAD~1").trimmingCharacters(in: .newlines)
        f.session.selectedCommit = parent
        try await TestSupport.eventually { f.session.commitDetail?.commit.hash == parent }
        XCTAssertNil(f.session.commitDetailError)
    }

    func testTheLogStartsOverWhenADetachedHeadMoves() async throws {
        let repo = try await working()
        // Detached: no branch is checked out, so the refs say nothing when HEAD moves.
        try await repo.git("checkout", "-q", "--detach")
        let hash = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        let f = fixture(connection(), directory: repo.path)
        try await TestSupport.eventually { f.session.git.repository != nil }
        f.session.tab = .commits
        try await TestSupport.eventually { f.session.log?.commits.first?.hash == hash }
        try await f.idle()

        try await repo.git("commit", "-q", "-m", "Try the retry queue", at: 1_760_000_600)
        let moved = try await repo.git("rev-parse", "HEAD").trimmingCharacters(in: .newlines)
        try await f.tick()
        try await TestSupport.eventually { f.session.log?.commits.prefix(2).map(\.hash) == [moved, hash] }
    }

    func testATransientFailureLeavesANeverResolvedTabWaiting() async throws {
        let source = FakeFilesSource.mockupAPI()
        repository(source)
        // Commits pages its log from HEAD's commit.
        history(source, Self.hash, [Self.record(Self.hash, parents: [Self.parent], subject: "Make webhook retries idempotent", at: 1_760_000_000)])
        source.fail("git", with: [.busy("The helper is busy")])
        let f = fixture(source, directory: api)
        f.session.tab = .commits
        try await TestSupport.eventually { calls(source, "rev-parse").count == 1 }
        try await f.idle()
        XCTAssertEqual(f.session.git, .loading, "No answer yet: ⇧⌘L's tab keeps waiting")
        XCTAssertEqual(f.session.tab, .commits)
        try await f.tick()
        try await TestSupport.eventually { f.session.git.repository != nil }
        XCTAssertEqual(f.session.tab, .commits)
    }

    func testGitResolvingWhileTheRootMovesToAFolderNotYetResolved() async throws {
        let source = FakeFilesSource.mockupAPI()
        repository(source)
        let f = fixture(source, directory: api)
        try await TestSupport.eventually { f.session.status != nil }
        try await f.idle()
        XCTAssertFalse(f.session.gitResolving)

        source.hangs = ["git " + api + "/src"]
        f.tab.directory = api + "/src"
        try await TestSupport.eventually { f.session.gitResolving }
        XCTAssertEqual(f.session.git, .repository(GitRepository(root: api)), "It may be the same repository: what shows stays")
        XCTAssertNotNil(f.session.status)
        f.tab.directory = api
        try await TestSupport.eventually { !f.session.gitResolving }

        source.hangs = []
        f.tab.directory = api + "/src"
        try await TestSupport.eventually { calls(source, "rev-parse --show-toplevel").count == 3 }
        try await f.idle()
        XCTAssertFalse(f.session.gitResolving)
        XCTAssertEqual(f.session.git, .repository(GitRepository(root: api)))

        // A prompt asks about the same folder again: nothing shown is stale, so no spinner.
        let redraws = Redraws()
        withObservationTracking { _ = f.session.gitResolving } onChange: { redraws.mark() }
        f.clock.now += 1
        f.coordinator.shellPromptedNow(f.session.id)
        try await TestSupport.eventually { calls(source, "rev-parse --show-toplevel").count == 4 }
        try await f.idle()
        XCTAssertFalse(redraws.marked)
    }
}
