import Foundation
import Observation

/// Why Review's git read gave no answer, worded as the Mac's git tabs word it (`GitQueries.output`, `GitError`).
enum ReviewGitError: Error, Equatable, Sendable, LocalizedError {
    /// The folder is outside any work tree (git's "not a git repository").
    case notRepository
    /// git ran and failed: its own words.
    case failed(String)
    /// git cannot run there: not installed on the host, or the connection's grant leaves git out.
    case unavailable(String)
    /// The read failed before git answered (the link dropped, the helper's deadline, a busy helper): says nothing
    /// about the repository, so what was shown stays and the next read asks again.
    case source(String)
    /// A whole-file read says the path is gone. Keep this typed until review relocation distinguishes it from an
    /// unreadable file, which must keep its comment numbers.
    case notFound(String)
    case notDirectory(String)

    var message: String {
        switch self {
        case .notRepository: "Not a repository"
        case .failed(let message), .unavailable(let message), .source(let message),
             .notFound(let message), .notDirectory(let message): message
        }
    }

    var errorDescription: String? { message }

    /// A failure of the way to git, not git's answer: a list keeps showing the last status without a note.
    var transient: Bool {
        if case .source = self { return true }
        return false
    }
}

/// How Review reads a repository on a host: the status with its counts, a change's diff, a file's text. The helper's
/// (its git and files parts, read-only: `git.read`, `file.read` and `file.text` in the grant) or a
/// script's.
struct ReviewGitReader: Sendable {
    /// `git status` with both sides' `--numstat` counts and the untracked files' line counts folded in, at `root`.
    var status: @Sendable (_ root: String) async throws -> GitStatus
    /// A change's diff at `root` (an untracked file's text as additions).
    var diff: @Sendable (_ root: String, _ change: GitChange) async throws -> GitDiff
    /// A file's text (an absolute path); nil when it is binary or too large to show.
    var text: @Sendable (_ path: String) async throws -> String?
    /// Forgets what the reader remembers of `root` between status reads (the untracked files' line counts, the
    /// binaries' sizes): the next status counts them again. Asked on an explicit refresh (pull, an agent's turn ending,
    /// foregrounding).
    var forget: @Sendable (_ root: String) -> Void = { _ in }

    /// Through the host's route: the Mac's git reads (`GitQueries`) and its files part for a whole file.
    static func helper(_ route: UInt64) -> ReviewGitReader {
        let git = ReviewHelperGit(source: HelperMobileFilesSource(route: route, host: "the host"), memory: .shared)
        return ReviewGitReader(status: { try await git.status($0) }, diff: { try await git.diff($0, $1) },
                               text: { try await git.text($0) }, forget: { git.memory.forget(git.key($0)) })
    }
}

/// The helper side of `ReviewGitReader`: the git part's reads (`GitQueries`: git runs in the repository's top folder,
/// every path is repository-relative), the files part's bounded reads of untracked files and of a whole file.
struct ReviewHelperGit: Sendable {
    let source: HelperMobileFilesSource
    let memory: ReviewGitMemory

    /// Untracked files counted per status, the bytes a count may read, and what one status may read for counts
    /// (`GitLoader.countedUntracked`, `countedBytes`, `countBudget`).
    static let countedUntracked = 50
    static let countedBytes: UInt64 = 256 << 10
    static let countBudget: UInt64 = 4 << 20
    /// Binaries whose sizes one status asks for (`GitLoader.sizedBinaries`).
    static let sizedBinaries = 16

    /// What the memory keeps for this connection and repository: a new connection (another route) counts again.
    func key(_ root: String) -> String { "\(source.route ?? 0)|\(root)" }

    private func queries(_ root: String) -> GitQueries { GitQueries(source: source, root: root) }

    /// Review's words for a grant without git (upstream's mobile reader), where the git tabs name their own setting.
    static let denied = "Git isn’t allowed on this host: turn on Files & git for it"

    /// A git read, its failure in Review's words.
    private func run<T>(_ read: () async throws(GitError) -> T) async throws(ReviewGitError) -> T {
        do throws(GitError) { return try await read() } catch {
            switch error {
            case .notRepository: throw .notRepository
            case .failed(let message): throw .failed(message)
            case .unavailable(let message): throw .unavailable(message == deniedByQueries ? Self.denied : message)
            case .source(let source): throw .source(source.message)
            }
        }
    }

    /// What `GitQueries` says of this source's grant without git: the only refusal Review words its own way.
    private var deniedByQueries: String? {
        guard case .unavailable(let words) = GitQueries.failure(HelperFailure(code: "permission_denied", message: ""), source: source, path: "")
        else { return nil }
        return words
    }

    // MARK: Status

    /// The status with both sides' counts, the untracked files' line counts and the binaries' sizes, as the Mac's
    /// `GitLoader.readStatus` folds them. `loadedAt` is left at the epoch for the caller.
    func status(_ root: String) async throws(ReviewGitError) -> GitStatus {
        let queries = queries(root)
        let porcelain = try await run { () throws(GitError) in try await queries.status() }
        let key = key(root)
        let known = memory.counted(key)
        var next: [String: ReviewGitMemory.Counted] = [:]
        var budget = Self.countBudget
        let untracked = porcelain.changes.filter { $0.area == .untracked && !$0.path.hasSuffix("/") && $0.representable }
            .prefix(Self.countedUntracked)
        for change in untracked {
            // Counted before and still untracked: nothing tells it changed until an explicit refresh forgets it.
            if let counted = known[change.path] {
                next[change.path] = counted
                continue
            }
            // What this read has left must cover the most a count reads: else a later read counts it.
            guard budget >= Self.countedBytes, let count = try? await queries.untrackedLines(change.path, limit: Self.countedBytes) else { continue }
            budget -= min(UInt64(count.read), budget)
            next[change.path] = ReviewGitMemory.Counted(lines: count.lines, binary: count.binary, size: count.size)
        }
        memory.setCounted(key, next)

        var changes = porcelain.changes.map { change -> GitChange in
            var change = change
            guard change.area == .untracked, let counted = next[change.path] else { return change }
            change.additions = counted.lines
            change.deletions = counted.lines.map { _ in 0 }
            change.binary = counted.binary
            if counted.binary { change.newSize = counted.size }
            return change
        }

        // A binary's sizes, so the list says "binary · 48 KB → 51 KB": at most `sizedBinaries` asked per status.
        let sizedBefore = memory.sized(key)
        var sized: [String: ReviewGitMemory.Sized] = [:], asked = 0
        for index in changes.indices where changes[index].binary && changes[index].area != .untracked && changes[index].representable {
            let change = changes[index]
            var found = sizedBefore[change.id]
            if found == nil, asked < Self.sizedBinaries {
                asked += 1
                if let sizes = try? await queries.sizes(change) { found = ReviewGitMemory.Sized(old: sizes.old, new: sizes.new) }
            }
            guard let found else { continue }
            sized[change.id] = found
            changes[index].oldSize = found.old
            changes[index].newSize = found.new
        }
        memory.setSized(key, sized)

        return GitStatus(branch: porcelain.branch, head: porcelain.head.map { String($0.prefix(7)) }, upstream: porcelain.upstream,
                         ahead: porcelain.ahead, behind: porcelain.behind, changes: changes,
                         loadedAt: Date(timeIntervalSince1970: 0), truncated: porcelain.truncated)
    }

    // MARK: Diff

    /// The change's diff: git's for a staged or unstaged one, the file's text as additions for an untracked one.
    func diff(_ root: String, _ change: GitChange) async throws(ReviewGitError) -> GitDiff {
        let queries = queries(root)
        return try await run { () throws(GitError) in try await queries.diff(change) }
    }

    // MARK: Text

    /// The whole file; nil for a binary, non-UTF-8 or too large file (`MobileParts.text`'s unsupported).
    func text(_ path: String) async throws(ReviewGitError) -> String? {
        guard let route = source.route else { throw .source("The host is offline") }
        do { return try await MobileParts.text(path, route: route) }
        catch let failure as HelperFailure {
            switch FilesSourceFailure(code: failure.code, message: failure.message).kind {
            case .unsupported: return nil
            case .notFound: throw .notFound(failure.message.isEmpty ? "The file does not exist" : failure.message)
            case .notDirectory: throw .notDirectory(failure.message.isEmpty ? "The folder does not exist" : failure.message)
            default: throw .source(FilesSourceError(failure, path: path, host: source.host).message)
            }
        }
        catch { throw .source(FilesSourceError(error, path: path, host: source.host).message) }
    }
}

/// What the helper reader keeps between status reads, per connection and repository: the untracked files' line counts
/// (reading them is what costs) and the binaries' sizes. A path keeps its count while it stays untracked and among the
/// counted ones, until `forget` (an explicit refresh); the Mac recounts on its listing's stamps, which the phone does
/// not list.
final class ReviewGitMemory: @unchecked Sendable {
    struct Counted: Hashable, Sendable {
        var lines: Int?
        var binary: Bool
        var size: UInt64
    }

    struct Sized: Hashable, Sendable {
        var old: UInt64
        var new: UInt64
    }

    static let shared = ReviewGitMemory()
    /// Repositories remembered before the memory starts again (connections come and go).
    static let capacity = 64

    private let lock = NSLock()
    private var counts: [String: [String: Counted]] = [:]

    private var sizes: [String: [String: Sized]] = [:]

    func counted(_ key: String) -> [String: Counted] { lock.withLock { counts[key] ?? [:] } }
    func sized(_ key: String) -> [String: Sized] { lock.withLock { sizes[key] ?? [:] } }

    func setCounted(_ key: String, _ value: [String: Counted]) {
        lock.withLock {
            if counts[key] == nil, counts.count >= Self.capacity { counts.removeAll() }
            counts[key] = value
        }
    }

    func setSized(_ key: String, _ value: [String: Sized]) {
        lock.withLock {
            if sizes[key] == nil, sizes.count >= Self.capacity { sizes.removeAll() }
            sizes[key] = value
        }
    }

    func forget(_ key: String) {
        lock.withLock {
            counts[key] = nil
            sizes[key] = nil
        }
    }
}

/// One repository's uncommitted changes as Review lists them (H2), read through the host's helper.
///
/// One read at a time: a refresh asked during a read runs once more after it (its callers wait for that one). A failed
/// read keeps the last status (S3 lists it dimmed while the host is offline). Nothing is read while the host has no
/// reader (offline, no grant). The list's `watch` reads on appear and then on the shared clock's 15 s ticks while it
/// shows (`HostTraffic`; every other tick under frugal mode), with the stats' samples; the screen refreshes on
/// foregrounding and pull to refresh, and `MobileReview.changed(host:)` refreshes a host's shown lists when an agent's
/// turn ends (it stops working). Changes an agent makes show at its turn's end; the ticks catch the rest (an edit made
/// in an editor on the host).
@MainActor @Observable
final class ReviewChanges {
    let place: ReviewPlace
    @ObservationIgnored private weak var review: MobileReview?
    /// The last status read; kept through failed reads.
    private(set) var status: GitStatus?
    /// The last read's failure, nil after one that answered.
    private(set) var failure: ReviewGitError?
    /// A read is running.
    private(set) var loading = false
    /// The bar's search (the list filters by path while it is open).
    var searching = false
    var query = ""

    /// The watch's cadence: the shared clock's (`HostTraffic`), at least `HostTraffic.frugalInterval` under frugal mode.
    @ObservationIgnored var interval: Duration = HostTraffic.interval
    @ObservationIgnored var frugal: @MainActor () -> Bool = { Frugal.active }
    @ObservationIgnored var sleep: @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    @ObservationIgnored var now: @MainActor () -> Date = { System.date() }
    /// Lists showing (their `watch` running): `MobileReview.changed(host:)` refreshes only these.
    @ObservationIgnored private(set) var shown = 0
    @ObservationIgnored private var reading: Task<Void, Never>?
    @ObservationIgnored private var again = false
    @ObservationIgnored private var recount = false

    init(place: ReviewPlace, review: MobileReview) {
        self.place = place
        self.review = review
    }

    var reader: ReviewGitReader? { review?.reader(place.host) }

    /// The failure's words, nil after a read that answered.
    var error: String? { failure?.message }

    /// Reads the status now, or once more after the read in flight; returns when the read covering this call ended.
    /// `fresh` recounts what the reader remembers (the untracked files' lines, the binaries' sizes).
    func refresh(fresh: Bool = false) async {
        if fresh { recount = true }
        if let reading {
            again = true
            await reading.value
            return
        }
        guard reader != nil else { return }
        let task = Task { await self.read() }
        reading = task
        await task.value
    }

    /// Reads on appear and on each tick of `interval` on the shared clock until the task is cancelled (a view's `.task`).
    func watch() async {
        shown += 1
        defer { shown -= 1 }
        await refresh()
        while !Task.isCancelled {
            let every = HostTraffic.cadence(interval, frugal: frugal())
            do { try await sleep(HostTraffic.wait(every: every, from: now()).delay) } catch { return }
            guard !Task.isCancelled else { return }
            await refresh()
        }
    }

    private func read() async {
        repeat {
            again = false
            guard let reader else { break }
            if recount {
                recount = false
                reader.forget(place.root)
            }
            set(loading: true)
            do {
                var next = try await reader.status(place.root)
                next.loadedAt = now()
                // A status equal to the shown one but for its time is not written again: the list does not redraw.
                if var same = status {
                    same.loadedAt = next.loadedAt
                    if same != next { status = next }
                } else {
                    status = next
                }
                if failure != nil { failure = nil }
            } catch {
                let failure = error as? ReviewGitError ?? .source(error.localizedDescription)
                if self.failure != failure { self.failure = failure }
            }
        } while again
        set(loading: false)
        reading = nil
    }

    private func set(loading: Bool) {
        if self.loading != loading { self.loading = loading }
    }
}
