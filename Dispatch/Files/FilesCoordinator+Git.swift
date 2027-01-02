import DispatchCore
import Foundation
import Observation

// The git side of files mode: the
// repository enclosing the shown folder, its status on the files loader's 2 s tick, the Files list's marks, the log,
// and the diffs the selections ask for. Everything runs only while files shows (`FilesLoader.shows`), every await is
// followed by a check that what it was for still holds, and a value equal to the one shown is never written again,
// so the views do not redraw or flash.

extension FilesCoordinator {
    /// The git state that belongs to this coordinator's loader.
    var git: GitLoader { loader.git }
}

/// Writes the session's git state (`FilesSession.git`, `gitResolving`, `status`, `changesSelection` as the status moves
/// under it, `log`, `commitDetail`, `commitDetailError`, `changesDiff`, `commitDiff`) and the `mark`s of its listings. Driven by the files loader's passes (root, source, visibility, the 2 s tick, shell
/// prompts) and by the session's own git inputs (its tab, selections, `logWanted`, scope and filter).
@MainActor final class GitLoader {
    struct Environment {
        /// The wait before a diff that has not answered shows as loading.
        var sleep: @Sendable (Duration) async throws -> Void
        var now: @MainActor () -> Date
    }

    /// A diff answering within this keeps the previous one on screen instead of flashing a loading state.
    static let loadingDelay: Duration = .milliseconds(150)
    /// A log read the helper refused as busy is asked again after this, up to `logRetries` times before the tick.
    static let logRetryDelay: Duration = .milliseconds(300)
    static let logRetries = 3
    /// Folders remembered per connection before the cache starts again.
    static let cachedFolders = 512

    var environment = Environment(sleep: { try await System.sleep(for: $0, "files.git.loading") }, now: { System.date() })
    private var watches: [UUID: Watch] = [:]
    private var cache: [FilesEndpoint: Cache] = [:]

    /// Resolved repositories per folder for one connection's source: a reconnect brings a new source and starts over.
    private struct Cache {
        weak var source: (any FilesSource)?
        var folders: [String: GitState] = [:]
    }

    // MARK: Entry points (the files loader)

    /// A files loader pass: what the session shows through (`source` nil while hidden or offline), its root, and
    /// whether the pass is the 2 s tick, a refresh or a prompt, on which the status (or, on Commits, the refs) is read
    /// again.
    func pass(_ session: FilesSession, source: (any FilesSource)?, folder: String?, tick: Bool, enabled: Bool = true) {
        let watch = self.watch(for: session)
        // Git turned off: nothing in flight, nothing kept, and nothing resolved until it is on again.
        guard enabled else {
            // Not shown either: a session change waking `sync` meanwhile starts nothing.
            watch.shows = false
            reset(session, watch)
            watch.resolved = nil
            watch.answered = nil
            watch.host = nil
            if session.git != .off { session.git = .off }
            if session.gitResolving { session.gitResolving = false }
            return
        }
        if session.git == .off { session.git = .loading }
        if let source {
            let host = (source.endpoint.isLocal ? "local:" : "remote:") + (source.hostLabel ?? "")
            // Another host's repository is not this one: start over as never resolved (the views treat `.loading` as
            // "may be a repository", so nothing falls back while the new host answers).
            if let previous = watch.host, previous != host {
                reset(session, watch)
                watch.resolved = nil
                watch.answered = nil
                if session.git != .loading { session.git = .loading }
            }
            watch.host = host
        }
        watch.source = source
        watch.folder = folder
        watch.shows = FilesLoader.shows(session) && source != nil && folder != nil
        guard watch.shows else { return stop(watch) }
        if tick || watch.prompted {
            watch.failed = nil
            // A detail or diff that failed is asked for again, once a tick rather than on every change.
            watch.sizesPaused = false
            for job in [watch.changes, watch.detail, watch.ahead, watch.commit, watch.signature, watch.trunk] {
                guard let job, job.failed else { continue }
                job.failed = false
                job.input = nil
            }
        }
        if watch.prompted {
            watch.prompted = false
            // A prompt may follow `git init`, `git add` or a commit: nothing cached about this folder holds. The
            // untracked files' line counts do: their stamps say which files changed.
            if let source, let folder { forgetCached(source, folder) }
            watch.resolved = nil
            watch.statusDue = true
            watch.refsDue = true
            watch.changes?.input = nil
            watch.unsized = []
            // `git add` or a commit changes the blobs a binary's sizes describe.
            watch.statusCache.sized = [:]
        } else if tick {
            // Commits reads the status too: its uncommitted row and the branch's ahead and behind come from it. After
            // failures (a status that hits the helper's deadline on a large tree, a lock) the reads back off, a tick
            // more each time up to about a minute; ⌘R or a prompt asks at once.
            if watch.statusSkip > 0 { watch.statusSkip -= 1 } else { watch.statusDue = true }
            if session.showsLog { watch.refsDue = true }
        }
        sync(watch)
    }

    /// The shell printed a prompt, or ⌘R: the next shown pass reads everything again.
    func prompted(_ id: UUID) { watches[id]?.prompted = true }

    func forget(_ id: UUID) {
        guard let watch = watches.removeValue(forKey: id) else { return }
        stop(watch)
    }

    // MARK: Test seams

    /// Whether the session has git work in flight: the repository, the status, the log, or a selection's load.
    func busy(_ id: UUID) -> Bool {
        guard let watch = watches[id] else { return false }
        return watch.resolving != nil || watch.statusTask != nil || watch.logTask != nil
            || [watch.changes, watch.detail, watch.ahead, watch.commit, watch.sizes, watch.trunk].contains { $0?.task != nil }
    }

    /// What the cache holds for a folder of this source.
    func cached(_ source: any FilesSource, _ folder: String) -> GitState? {
        guard let entry = cache[source.endpoint], entry.source === source else { return nil }
        return entry.folders[folder]
    }

    // MARK: Reconciling

    private func watch(for session: FilesSession) -> Watch {
        if let watch = watches[session.id], watch.session === session { return watch }
        if let old = watches[session.id] { stop(old) }
        let watch = Watch(session: session)
        watches[session.id] = watch
        return watch
    }

    /// Starts whatever the session's state asks for and is not loaded or loading.
    private func sync(_ watch: Watch) {
        guard let session = watch.session, watches[session.id] === watch else { return }
        arm(session, watch)
        guard watch.shows, let source = watch.source, let folder = watch.folder else { return }
        if watch.tab != session.tab || watch.logShown != session.showsLog {
            // Coming to Commits, or back from it, read what the tab shows again rather than wait for the tick; moving
            // between its rows reads nothing new.
            if session.showsLog, watch.logShown != true {
                watch.refsDue = true
                watch.statusDue = true
            } else if !session.showsLog, watch.logShown == true {
                watch.statusDue = true
            }
            watch.tab = session.tab
            watch.logShown = session.showsLog
        }
        resolve(session, watch, source, folder)
        // While another folder resolves, the last answer stays shown and nothing new starts.
        guard watch.resolved == Key(source, folder), let repository = session.git.repository else { return }
        let queries = GitQueries(source: source, root: repository.root)
        // The log first: every tab's git reads share the helper's two git workers, so what is asked first runs first.
        log(session, watch, queries, repository)
        status(session, watch, queries, repository)
        changesDiff(session, watch, queries, repository)
        detail(session, watch, queries, repository)
        signature(session, watch, queries, repository)
        commitDiff(session, watch, queries, repository)
        overview(session, watch, queries, repository)
    }

    /// One observation at a time, like the files loader's: the session's git inputs wake `sync`.
    private func arm(_ session: FilesSession, _ watch: Watch) {
        guard !watch.armed else { return }
        watch.armed = true
        withObservationTracking {
            _ = session.tab
            _ = session.logWanted
            _ = session.logScope
            _ = session.logRef
            _ = session.logTagged
            _ = session.logFilter
            _ = session.selectedCommit
            _ = session.changesSelection
            _ = session.commitFile
            _ = session.status
            _ = session.commitDetail
            _ = session.fileOpened
            _ = session.sizesWanted
            _ = session.commitPending
            _ = session.commitAhead
        } onChange: { [weak self, weak watch] in
            Task { @MainActor [weak self, weak watch] in
                guard let self, let watch else { return }
                watch.armed = false
                self.sync(watch)
            }
        }
    }

    /// Hidden or offline: nothing runs. What shows stays; the next shown pass picks up from there.
    private func stop(_ watch: Watch) {
        cancelResolving(watch)
        watch.statusTask?.cancel()
        watch.statusTask = nil
        watch.statusToken += 1
        watch.statusAttempt = nil
        watch.logTask?.cancel()
        watch.logTask = nil
        watch.logAttempt = nil
        for job in [watch.changes, watch.detail, watch.ahead, watch.commit, watch.signature, watch.sizes, watch.trunk] {
            job?.task?.cancel()
            job?.timer?.cancel()
        }
        watch.changes = nil
        watch.detail = nil
        watch.ahead = nil
        watch.commit = nil
        watch.signature = nil
        watch.sizes = nil
        watch.trunk = nil
    }

    /// A different repository (or none): everything read from the last one goes, selections included.
    private func reset(_ session: FilesSession, _ watch: Watch) {
        stop(watch)
        watch.marks = nil
        watch.statusCache = GitStatusEnricher.Cache()
        watch.pages = nil
        watch.pagesTarget = nil
        watch.refs = []
        watch.head = nil
        if session.status != nil { session.status = nil }
        if session.log != nil { session.log = nil }
        if session.statusError != nil { session.statusError = nil }
        if session.logError != nil { session.logError = nil }
        watch.statusFailures = 0
        watch.statusSkip = 0
        if session.changesSelection != nil { session.changesSelection = nil }
        if session.changesDiff != nil { session.changesDiff = nil }
        if session.selectedCommit != nil { session.selectedCommit = nil }
        if session.commitDetail != nil { session.commitDetail = nil }
        if session.commitDetailError != nil { session.commitDetailError = nil }
        if session.commitPending != nil { session.commitPending = nil }
        if session.commitAhead != nil { session.commitAhead = nil }
        session.commitDetails = [:]
        if !session.signatureChecks.isEmpty { session.signatureChecks = [:] }
        if session.commitFile != nil { session.commitFile = nil }
        if session.commitDiff != nil { session.commitDiff = nil }
        if session.logWanted != GitLink.page { session.logWanted = GitLink.page }
        // Another repository's branch names nothing here.
        if session.logRef != nil { session.logRef = nil }
        if !session.gitRefs.isEmpty { session.gitRefs = [] }
        watch.sizedAlone = []
        watch.unsized = []
        if !session.commitSizes.isEmpty { session.commitSizes = [:] }
        if !session.sizesWanted.isEmpty { session.sizesWanted = [] }
        if !session.trunkKnown.isEmpty { session.trunkKnown = [] }
    }

    private func apply(_ state: GitState, _ session: FilesSession, _ watch: Watch) {
        // Another repository than the one shown (or none now) drops what was read from it. A first answer replaces
        // nothing: a restored view's commit and change (`FilesCoordinator.restoreView`) are this repository's.
        if let shown = session.git.repository, shown != state.repository { reset(session, watch) }
        if session.git != state { session.git = state }
    }

    // MARK: Repository

    private func resolve(_ session: FilesSession, _ watch: Watch, _ source: any FilesSource, _ folder: String) {
        let key = Key(source, folder)
        if watch.resolved == key {
            // Back at the folder `git` answers for: an answer still coming for another one is moot.
            if watch.resolvingKey != nil { cancelResolving(watch) }
            return
        }
        if let state = cached(source, folder) {
            cancelResolving(watch)
            watch.resolved = key
            watch.answered = key
            apply(state, session, watch)
            showResolving(watch)
            return
        }
        guard watch.resolvingKey != key, watch.failed != key else { return }
        watch.resolving?.cancel()
        watch.resolvingKey = key
        showResolving(watch)
        watch.resolving = Task { [weak self, weak watch] in
            let result: Result<GitRepository?, GitError>
            do throws(GitError) { result = .success(try await GitQueries.repository(of: folder, source: source)) } catch { result = .failure(error) }
            guard let self, let watch, watch.resolvingKey == key else { return }
            watch.resolving = nil
            watch.resolvingKey = nil
            self.showResolving(watch)
            guard watch.shows, watch.source === source, watch.folder == folder, let session = watch.session else { return }
            let state: GitState
            switch result {
            case .success(let repository?): state = .repository(repository)
            case .success(nil), .failure(.notRepository): state = .none
            // git is missing, the grant leaves it out, or git refused the folder (dubious ownership): an answer.
            case .failure(.unavailable(let message)), .failure(.failed(let message)): state = .unavailable(message)
            case .failure(.source(.notFound)), .failure(.source(.notDirectory)):
                // The folder is gone, so no repository holds it; not remembered, as it may come back, and asked again
                // on the next tick.
                watch.failed = key
                watch.answered = key
                self.apply(.none, session, watch)
                return
            case .failure(.source):
                // Offline, past the deadline, a busy or broken helper: no answer. What shows stays (on a tab never
                // resolved that is `.loading`, so ⇧⌘L's Commits waits instead of falling back to Files for good) and
                // the next tick asks again.
                watch.failed = key
                return
            }
            self.store(state, source, folder)
            watch.resolved = key
            watch.answered = key
            self.apply(state, session, watch)
            self.sync(watch)
        }
    }

    private func cancelResolving(_ watch: Watch) {
        watch.resolving?.cancel()
        watch.resolving = nil
        watch.resolvingKey = nil
        showResolving(watch)
    }

    /// `gitResolving`: the shown folder's repository is being asked for while `git` still answers for another folder
    /// (or none yet). Asking again about the same folder, after a prompt, is not resolving: nothing shown is stale.
    private func showResolving(_ watch: Watch) {
        guard let session = watch.session else { return }
        let resolving = watch.resolvingKey.map { $0 != watch.answered } ?? false
        if session.gitResolving != resolving { session.gitResolving = resolving }
    }

    private func store(_ state: GitState, _ source: any FilesSource, _ folder: String) {
        cache = cache.filter { $0.value.source != nil }
        if cache[source.endpoint]?.source !== source || (cache[source.endpoint]?.folders.count ?? 0) >= Self.cachedFolders {
            cache[source.endpoint] = Cache(source: source)
        }
        cache[source.endpoint]?.folders[folder] = state
    }

    private func forgetCached(_ source: any FilesSource, _ folder: String) {
        guard cache[source.endpoint]?.source === source else { return }
        cache[source.endpoint]?.folders[folder] = nil
    }

    /// The repository vanished under a query (`rm -rf .git`): forget it and say so.
    private func lost(_ session: FilesSession, _ watch: Watch) {
        if let source = watch.source, let folder = watch.folder {
            forgetCached(source, folder)
            store(.none, source, folder)
        }
        apply(.none, session, watch)
    }

    /// How many failed status reads the back-off grows over: 1, 3, 7, 15, then 31 ticks skipped (about a minute).
    static let statusBackoff = 5

    /// A failure the git tabs show: git's own error or the source's, not a cancel, nor what replaces the tab's state
    /// (no repository, git unavailable).
    nonisolated static func reports(_ error: GitError) -> Bool {
        switch error {
        case .failed: true
        case .source(let reason): reason != .cancelled
        case .notRepository, .unavailable: false
        }
    }

    private func failed(_ error: GitError, _ session: FilesSession, _ watch: Watch) {
        switch error {
        case .notRepository: lost(session, watch)
        case .unavailable(let message): apply(.unavailable(message), session, watch)
        case .failed, .source: break
        }
    }

    // MARK: Status and marks

    /// Every tab reads the status on the tick, after a prompt and when Commits is entered or left: the header counts its
    /// files, Commits shows them as its uncommitted row and lists them when that row is selected, and the branch's ahead
    /// and behind.
    private func status(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        let due = watch.statusDue || watch.statusAttempt != repository
        guard due else { return }
        // On Commits the log is what shows: its first read goes ahead of a status read, which on a large tree holds a
        // git worker for seconds. The status follows as the log answers (its task's end syncs again).
        if session.tab == .commits, session.log == nil, watch.logTask != nil { return }
        // A tick or prompt during a read leaves `statusDue` set: the next read starts when this one ends, so what the
        // shell changed after it began is still read.
        guard watch.statusTask == nil else { return }
        watch.statusDue = false
        watch.statusAttempt = repository
        let cache = watch.statusCache
        let listed = listedFiles(session, repository, marks: watch.marks)
        let source = queries.source
        watch.statusToken += 1
        let token = watch.statusToken
        watch.statusTask = Task { [weak self, weak watch] in
            let result = await Self.readStatus(queries, cache: cache, listed: listed)
            guard let self, let watch, watch.statusToken == token else { return }
            watch.statusTask = nil
            defer { self.sync(watch) }
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository else { return }
            switch result {
            case .success(let read):
                watch.statusCache = read.cache
                var status = read.status
                status.loadedAt = self.environment.now()
                let previous = session.status.map(GitChangesText.ordered) ?? []
                if let shown = session.status {
                    var same = shown
                    same.loadedAt = status.loadedAt
                    if same != status { session.status = status }
                } else {
                    session.status = status
                }
                if session.statusError != nil { session.statusError = nil }
                watch.statusFailures = 0
                watch.statusSkip = 0
                self.reconcileSelection(session, previous: previous)
                watch.marks = read.marks
            case .failure(let error):
                self.failed(error, session, watch)
                guard Self.reports(error) else { return }
                if session.statusError != error.message { session.statusError = error.message }
                watch.statusFailures = min(watch.statusFailures + 1, Self.statusBackoff)
                watch.statusSkip = (1 << watch.statusFailures) - 1
            }
        }
    }

    /// The uncommitted selection under a new status (`GitChangesText.reconciled`): the same change, else its path in the
    /// area it moved to (`git add`), else the change now where it was, else the first. Nothing selected stays so unless
    /// Commits shows the uncommitted changes; then the first change is picked, as their files show it picked.
    private func reconcileSelection(_ session: FilesSession, previous: [GitChange]) {
        guard let status = session.status, session.changesSelection != nil || session.showsUncommitted else { return }
        let selection = GitChangesText.reconciled(session.changesSelection, previous: previous,
                                                  current: GitChangesText.ordered(status))
        guard selection != session.changesSelection else { return }
        // A file whose change is gone closes rather than give way to the one now in its place.
        if session.fileOpened {
            let old = previous.first { $0.id == session.changesSelection }?.path
            if old == nil || status.changes.first(where: { $0.id == selection })?.path != old { session.fileOpened = false }
        }
        session.changesSelection = selection
    }

    /// Size and modification time of the files the last status (`marks`) changed or left untracked whose folders are
    /// listed: a count, or a binary's sizes, is redone when they change.
    private func listedFiles(_ session: FilesSession, _ repository: GitRepository, marks: GitMarks?) -> [String: GitStatusEnricher.Stamp] {
        guard let marks, !marks.isEmpty else { return [:] }
        let root = repository.root
        var out: [String: GitStatusEnricher.Stamp] = [:]
        for (path, state) in session.listings where FilesPath.isWithin(path, root) {
            let folder = path == root ? "" : String(path.dropFirst(root == "/" ? 1 : root.count + 1))
            for entry in state.entries where entry.isRegularFile && entry.name != ".git" {
                let relative = folder.isEmpty ? entry.name : folder + "/" + entry.name
                guard let mark = marks.mark(relative, directory: false), mark != GitChangeKind.ignored.rawValue else { continue }
                out[relative] = GitStatusEnricher.Stamp(size: entry.size, modified: entry.modified)
            }
        }
        return out
    }

    private struct StatusRead: Sendable {
        var status: GitStatus
        var marks: GitMarks
        var cache: GitStatusEnricher.Cache
    }

    /// The status, both sides' counts, the untracked files' line counts and the binaries' sizes, folded into one
    /// `GitStatus`.
    private nonisolated static func readStatus(_ queries: GitQueries, cache: GitStatusEnricher.Cache,
                                               listed: [String: GitStatusEnricher.Stamp]) async -> Result<StatusRead, GitError> {
        do {
            let porcelain = try await queries.status()
            let enriched = try await GitStatusEnricher.enrich(porcelain, using: queries, cache: cache, listed: listed)
            return .success(StatusRead(status: enriched.status, marks: GitMarks(porcelain), cache: enriched.cache))
        } catch let error as GitError {
            return .failure(error)
        } catch {
            return .failure(.source(.cancelled))
        }
    }

    // MARK: Log

    private func log(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard session.showsLog else { return }
        let target = LogTarget(repository: repository, scope: session.logScope, filter: session.logFilter,
                               ref: session.logScope == .branch ? session.logRef : nil, tagged: session.logTagged)
        let wanted = max(session.logWanted, GitLink.page)
        if watch.logTask != nil {
            // A different scope or filter replaces the read in flight; more of the same waits for it.
            guard watch.logTarget != target else { return }
            watch.logTask?.cancel()
            watch.logTask = nil
        }
        let base: GitLogPages?
        let checkRefs: Bool
        if watch.pagesTarget != target || watch.pages == nil {
            guard watch.logAttempt != target || watch.refsDue else { return }
            base = nil
            checkRefs = true
        } else if let pages = watch.pages, pages.queries.contains(where: { !$0.exhausted && $0.commits.count < wanted }) {
            base = pages
            checkRefs = watch.refsDue
        } else if watch.refsDue {
            base = watch.pages
            checkRefs = true
        } else {
            return
        }
        watch.refsDue = false
        watch.logAttempt = target
        watch.logTarget = target
        let refs = watch.refs, head = watch.head, source = queries.source
        watch.logToken += 1
        let token = watch.logToken
        watch.logTask = Task { [weak self, weak watch] in
            let result = await Self.readLog(queries, target: target, base: base, refs: refs, head: head, checkRefs: checkRefs,
                                            wanted: wanted)
            guard let self, let watch, watch.logToken == token else { return }
            watch.logTask = nil
            defer { self.sync(watch) }
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository,
                  session.logScope == target.scope, session.logFilter == target.filter,
                  session.logRef == target.ref, session.logTagged == target.tagged else { return }
            switch result {
            case .success(let read):
                let moved = read.refs != watch.refs || read.head != watch.head
                watch.refs = read.refs
                watch.head = read.head
                watch.pages = read.pages
                watch.pagesTarget = target
                if session.gitRefs != read.refs { session.gitRefs = read.refs }
                if read.refGone {
                    // The branch shown was deleted: its history gives way to HEAD's, which this read loaded.
                    session.logRef = nil
                    watch.pagesTarget?.ref = nil
                }
                let log = GitLog(commits: GitRefs.merge(read.pages.commits, refs: read.refs), exhausted: read.pages.exhausted,
                                 scope: target.scope, filter: target.filter, loadedAt: self.environment.now(),
                                 ref: read.refGone ? nil : target.ref, tagged: target.tagged)
                if let shown = session.log {
                    var same = shown
                    same.loadedAt = log.loadedAt
                    if same != log { session.log = log }
                } else {
                    session.log = log
                }
                if session.logError != nil { session.logError = nil }
                if moved {
                    // A commit, checkout or fetch: the detail's chips may have changed too.
                    if let detail = session.commitDetail {
                        let merged = GitRefs.merge(detail, refs: read.refs)
                        if merged != detail { session.commitDetail = merged }
                    }
                }
            case .failure(let error):
                self.failed(error, session, watch)
                // A busy helper (its git queue full of other tabs' status reads) or a dropped request: ask again
                // shortly rather than on the next tick, a few times. git's own error, or the retries spent, shows.
                let retrying: Bool = if case .source(let reason) = error, reason != .cancelled,
                                        watch.logRetries < Self.logRetries { true } else { false }
                if !retrying, session.log == nil, Self.reports(error), session.logError != error.message {
                    session.logError = error.message
                }
                guard case .source(let reason) = error, reason != .cancelled, watch.logRetries < Self.logRetries else { return }
                watch.logRetries += 1
                Task { [weak self, weak watch] in
                    try? await self?.environment.sleep(Self.logRetryDelay)
                    guard let self, let watch, watch.logTask == nil, watch.logAttempt == target else { return }
                    watch.logAttempt = nil
                    self.sync(watch)
                }
                return
            }
            watch.logRetries = 0
        }
    }

    private struct LogRead: Sendable {
        var pages: GitLogPages
        var refs: [GitRefRecord]
        var head: String?
        /// The target's branch is not among the refs: the pages are HEAD's.
        var refGone = false
    }

    /// The refs and HEAD (when asked) and the log: from the start when there is no base or either moved, else the
    /// base's unfinished queries filled up to `wanted`. HEAD is read beside the refs because a detached HEAD moves
    /// without any of them; the new pages start from it (`GitLogPages.tip`).
    private nonisolated static func readLog(_ queries: GitQueries, target: LogTarget, base: GitLogPages?, refs: [GitRefRecord],
                                            head: String?, checkRefs: Bool, wanted: Int) async -> Result<LogRead, GitError> {
        do throws(GitError) {
            // The helper reads both fields together; asking for either separately would repeat that whole read.
            let (current, tip) = checkRefs ? try await queries.branches() : (refs, head)
            // A branch shown in place of HEAD's pages from its own commit.
            let shown = target.ref.flatMap { ref in current.first { $0.refname == ref }?.hash }
            let refGone = target.ref != nil && shown == nil
            var pages: GitLogPages
            if let base, current == refs, tip == head, !refGone {
                pages = base
            } else {
                pages = GitLogPages(scope: target.scope, filter: target.filter, tip: shown ?? tip, tagged: target.tagged)
            }
            let loaded = base?.queries.map(\.commits.count).max() ?? 0
            try await pages.fill(max(wanted, loaded), with: queries)
            return .success(LogRead(pages: pages, refs: current, head: tip, refGone: refGone))
        } catch {
            return .failure(error)
        }
    }

    // MARK: Selections

    /// The uncommitted change picked while Commits shows the uncommitted changes: git's diff for staged and unstaged
    /// changes, the file itself for an untracked one. Read again when the status shows the change differently (its
    /// counts moved) or after a prompt. Once the row goes, its selection moves: to HEAD's commit once the log holds it
    /// (the commit just made, or the one the changes were undone back to), and over another branch's history or the
    /// tagged commits, which the row does not top, to the first.
    private func changesDiff(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        if session.selectedCommit == FilesSession.uncommitted, let status = session.status, session.logUncommitted == 0 {
            let commits = session.log?.commits ?? []
            if let head = status.head, let commit = commits.first(where: { $0.hash.hasPrefix(head) }) {
                session.selectedCommit = commit.hash
            } else if session.logRef != nil || session.logTagged || status.head == nil {
                session.selectedCommit = commits.first?.hash
            }
        }
        if session.showsLog, !session.fileOpened {
            // The files only list: none of their diffs is read until one is opened.
            cancel(&watch.changes)
            if session.changesDiff != nil { session.changesDiff = nil }
            return
        }
        guard session.showsUncommitted else {
            // Nothing left to pick (all committed): the last diff goes too; a pick left behind keeps its diff.
            if session.changesSelection == nil, session.changesDiff != nil {
                cancel(&watch.changes)
                session.changesDiff = nil
            }
            return
        }
        if let status = session.status, session.changesSelection.map({ id in !status.changes.contains { $0.id == id } }) ?? true {
            // Coming to the row with nothing picked, or with a pick the status does not list.
            reconcileSelection(session, previous: GitChangesText.ordered(status))
        }
        guard let id = session.changesSelection else {
            cancel(&watch.changes)
            if session.changesDiff != nil { session.changesDiff = nil }
            return
        }
        guard let status = session.status else { return }
        guard let change = status.changes.first(where: { $0.id == id }) else {
            // The change is gone (committed, reverted, or staged and so in another group).
            cancel(&watch.changes)
            if session.changesDiff != nil { session.changesDiff = nil }
            return
        }
        if let job = watch.changes, job.key == id, job.input == AnyHashable(change) { return }
        let fresh = watch.changes?.key != id || session.changesDiff?.key != id
        load(.changes, watch, key: id, input: change, fresh: fresh, repository: repository, source: queries.source) {
            () async throws(GitError) -> GitDiff in try await queries.diff(change)
        }
    }

    /// The selected commit's signature, checked once it is known to carry one (the log says so), beside its detail:
    /// gpg can take a moment, so the files and diff never wait for it. Kept by hash; a failed source asks on the tick.
    private func signature(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard session.tab == .commits, let hash = session.selectedCommit, hash != FilesSession.uncommitted,
              session.log?.commits.first(where: { $0.hash == hash })?.signature != nil,
              session.signatureChecks[hash] == nil else { return }
        if let job = watch.signature, job.key == hash, job.input != nil { return }
        cancel(&watch.signature)
        let source = queries.source
        let job = Job(key: hash, input: hash)
        watch.signature = job
        job.task = Task { [weak self, weak watch, weak job] in
            let check = await queries.verify(hash)
            guard self != nil, let watch, let job, watch.signature === job else { return }
            job.task = nil
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository
            else { return }
            guard let check else {
                job.failed = true
                return
            }
            session.signatureChecks[hash] = check
        }
    }

    private func detail(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard session.tab == .commits else { return }
        guard let hash = session.selectedCommit, hash != FilesSession.uncommitted else {
            cancel(&watch.detail)
            if session.commitDetail != nil { session.commitDetail = nil }
            if session.commitDetailError != nil { session.commitDetailError = nil }
            return
        }
        // Loaded or loading; a failed or cancelled load has no input and is read again.
        if let job = watch.detail, job.key == hash, job.input != nil { return }
        // Another commit's error is not this one's; a retry keeps its own until it answers.
        if watch.detail?.key != hash, session.commitDetailError != nil { session.commitDetailError = nil }
        // Being read ahead: its answer comes here (`ahead`).
        if let job = watch.ahead, job.key == hash, job.task != nil { return }
        cancel(&watch.detail)
        let source = queries.source
        let job = Job(key: hash, input: hash)
        watch.detail = job
        if let known = session.commitDetails[hash] {
            let merged = GitRefs.merge(known, refs: watch.refs)
            if session.commitDetail != merged { session.commitDetail = merged }
            return
        }
        job.task = Task { [weak self, weak watch, weak job] in
            let result: Result<GitCommitDetail, GitError>
            do throws(GitError) { result = .success(try await queries.commit(hash)) } catch { result = .failure(error) }
            guard let self, let watch, let job, watch.detail === job else { return }
            job.task = nil
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository,
                  session.selectedCommit == hash else { return }
            switch result {
            case .success(let detail):
                let merged = GitRefs.merge(detail, refs: watch.refs)
                session.commitDetails[hash] = merged
                if session.commitDetail != merged { session.commitDetail = merged }
                if session.commitDetailError != nil { session.commitDetailError = nil }
            case .failure(.source(.cancelled)):
                // Read again on the next sync.
                job.input = nil
            case .failure(let error):
                // Shown in the detail pane instead of a spinner that never ends; the next tick asks again.
                job.failed = true
                if session.commitDetail != nil { session.commitDetail = nil }
                if session.commitDetailError != error.message { session.commitDetailError = error.message }
                self.failed(error, session, watch)
            }
        }
    }

    /// The file picked in the commit's detail; waits for that detail, which says whether it was renamed.
    private func commitDiff(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard session.tab == .commits else { return }
        guard let hash = session.selectedCommit, hash != FilesSession.uncommitted, let path = session.commitFile else {
            cancel(&watch.commit)
            if session.commitDiff != nil { session.commitDiff = nil }
            return
        }
        guard let detail = session.commitDetail, detail.commit.hash == hash else { return }
        let key = hash + ":" + path
        // Loaded or loading; a failed or cancelled load has no input and is read again.
        if let job = watch.commit, job.key == key, job.input != nil { return }
        let fresh = session.commitDiff?.key != key
        let old = detail.files.first { $0.path == path }?.oldPath, commit = detail.commit
        load(.commit, watch, key: key, input: key, fresh: fresh, repository: repository, source: queries.source) {
            () async throws(GitError) -> GitDiff in try await queries.commitDiff(commit, path: path, oldPath: old)
        }
    }

    // MARK: Around the log

    /// What Commits shows beyond the log: where the branch left main and the sizes of the
    /// commits in sight. 
    private func overview(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard session.showsLog, session.log != nil else { return }
        ahead(session, watch, queries, repository)
        trunk(session, watch, queries, repository)
        sizes(session, watch, queries, repository)
    }

    /// Details kept (`FilesSession.commitDetails`).
    static let detailsKept = 100

    /// The detail of the commit clicked, which opens with it (`FilesSession.pick`), else of the one that may be next.
    private func ahead(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard let hash = session.commitPending ?? session.commitAhead, hash != FilesSession.uncommitted,
              session.commitDetails[hash] == nil, session.commitDetail?.commit.hash != hash else { return }
        if let job = watch.ahead, job.key == hash, job.input != nil { return }
        cancel(&watch.ahead)
        let source = queries.source
        let job = Job(key: hash, input: hash)
        watch.ahead = job
        job.task = Task { [weak self, weak watch, weak job] in
            var detail: GitCommitDetail?
            do throws(GitError) { detail = try await queries.commit(hash) } catch {}
            guard let self, let watch, let job, watch.ahead === job else { return }
            job.task = nil
            job.failed = detail == nil
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository else { return }
            if let detail {
                if session.commitDetails.count >= Self.detailsKept { session.commitDetails = [:] }
                session.commitDetails[hash] = GitRefs.merge(detail, refs: watch.refs)
            }
            // Without an answer it opens all the same: its own read says why.
            if session.commitPending == hash || session.selectedCommit == hash { session.open(hash) }
            self.sync(watch)
        }
    }

    /// Main's history read up to where it meets the log, this many pages at most.
    static let trunkPages = 5

    /// A main that went on since the branch left it stands at a commit this log does not hold: its own newest commits are
    /// read, until they reach one that it does.
    private func trunk(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard let log = session.log, log.linked, log.scope == .branch,
              let trunk = GitHistory.trunk(session.gitRefs, shown: log.ref), !trunk.itself else { return }
        let key = ([log.commits.first?.hash ?? "", String(log.commits.count)] + trunk.tips).joined(separator: " ")
        if let job = watch.trunk, job.key == key, job.input != nil { return }
        cancel(&watch.trunk)
        let job = Job(key: key, input: key)
        watch.trunk = job
        let loaded = Set(log.commits.map(\.hash)), missing = trunk.tips.filter { !loaded.contains($0) && !session.trunkKnown.contains($0) }
        guard !missing.isEmpty else { return }
        let source = queries.source
        job.task = Task { [weak self, weak watch, weak job] in
            var known: Set<String> = []
            var failed = false
            do throws(GitError) {
                for tip in missing {
                    for page in 0..<Self.trunkPages {
                        let read = try await queries.log(scope: .branch, skip: page * GitLink.page, count: GitLink.page, from: tip)
                        let hashes = read.commits.map(\.hash)
                        known.formUnion(hashes)
                        if read.exhausted || hashes.contains(where: loaded.contains) { break }
                    }
                }
            } catch { failed = true }
            guard let self, let watch, let job, watch.trunk === job else { return }
            job.task = nil
            job.failed = failed
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository else { return }
            if !known.isSubset(of: session.trunkKnown) { session.trunkKnown.formUnion(known) }
            self.sync(watch)
        }
    }

    /// The sizes of the rows in sight, a batch in one git process, kept by hash. A batch that fails (one commit too large
    /// for the helper's deadline) is asked for one by one, and the commit that fails alone not again until ⌘R.
    private func sizes(_ session: FilesSession, _ watch: Watch, _ queries: GitQueries, _ repository: GitRepository) {
        guard watch.sizes?.task == nil, !watch.sizesPaused else { return }
        let wanted = session.sizesWanted.filter { session.commitSizes[$0] == nil && !watch.unsized.contains($0) }.sorted()
        let together = wanted.filter { !watch.sizedAlone.contains($0) }
        let batch = Array(together.isEmpty ? wanted.prefix(1) : together.prefix(GitQueries.sizesLimit))
        guard !batch.isEmpty else { return }
        let source = queries.source
        let job = Job(key: batch[0], input: batch[0])
        watch.sizes = job
        job.task = Task { [weak self, weak watch, weak job] in
            let result: Result<[String: GitCommitSize], GitError>
            do throws(GitError) { result = .success(try await queries.sizes(batch)) } catch { result = .failure(error) }
            guard let self, let watch, let job, watch.sizes === job else { return }
            job.task = nil
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository else { return }
            var read: [String: GitCommitSize] = [:]
            switch result {
            case .success(let sizes): read = sizes
            case .failure(.source(.cancelled)), .failure(.source(.offline)), .failure(.source(.busy)),
                 .failure(.unavailable), .failure(.notRepository):
                // No answer: the next tick asks again.
                watch.sizesPaused = true
                return
            case .failure: break
            }
            if !read.isEmpty { session.commitSizes.merge(read) { _, new in new } }
            let left = batch.filter { read[$0] == nil }
            if batch.count > 1 { watch.sizedAlone.formUnion(left) } else { watch.unsized.formUnion(left) }
            self.sync(watch)
        }
    }

    private enum Slot { case changes, commit }

    /// Loads a diff into its slot. The previous diff stays until the new one answers; one slower than `loadingDelay`
    /// shows as loading under its new key meanwhile.
    private func load(_ slot: Slot, _ watch: Watch, key: String, input: AnyHashable, fresh: Bool, repository: GitRepository,
                      source: any GitSource, _ body: @escaping @Sendable () async throws(GitError) -> GitDiff) {
        switch slot {
        case .changes: cancel(&watch.changes)
        case .commit: cancel(&watch.commit)
        }
        let job = Job(key: key, input: input)
        switch slot {
        case .changes: watch.changes = job
        case .commit: watch.commit = job
        }
        func current(_ watch: Watch) -> Job? { slot == .changes ? watch.changes : watch.commit }
        func valid(_ watch: Watch) -> FilesSession? {
            guard watch.shows, watch.source === source, let session = watch.session, session.git.repository == repository
            else { return nil }
            return session
        }
        func write(_ state: GitDiffState, _ session: FilesSession) {
            switch slot {
            case .changes: if session.changesDiff != state { session.changesDiff = state }
            case .commit: if session.commitDiff != state { session.commitDiff = state }
            }
        }
        if fresh {
            let sleep = environment.sleep
            job.timer = Task { [weak watch, weak job] in
                do { try await sleep(Self.loadingDelay) } catch { return }
                guard let watch, let job, current(watch) === job, job.task != nil, let session = valid(watch) else { return }
                write(GitDiffState(key: key, loading: true), session)
            }
        }
        job.task = Task { [weak self, weak watch, weak job] in
            let result: Result<GitDiff, GitError>
            do throws(GitError) { result = .success(try await body()) } catch { result = .failure(error) }
            var parsed: GitDiffParsed?
            if case .success(let diff) = result { parsed = await Self.parse(diff) }
            guard let self, let watch, let job, current(watch) === job else { return }
            job.task = nil
            job.timer?.cancel()
            job.timer = nil
            guard let session = valid(watch) else { return }
            switch result {
            case .success(let diff): write(GitDiffState(key: key, diff: diff, parsed: parsed), session)
            case .failure(.source(.cancelled)):
                // Read again on the next sync.
                job.input = nil
            case .failure(let error):
                if case .notRepository = error { return self.lost(session, watch) }
                // Asked again on the next tick (`pass`); the error shows until then.
                job.failed = true
                write(GitDiffState(key: key, error: error.message), session)
            }
        }
    }

    /// The diff's lines for the view, parsed here rather than in the frame that first draws them.
    @concurrent nonisolated private static func parse(_ diff: GitDiff) async -> GitDiffParsed? {
        diff.binary ? nil : GitDiffParsed(presentation: GitDiffPresentation.parse(diff.text))
    }

    private func cancel(_ job: inout Job?) {
        job?.task?.cancel()
        job?.timer?.cancel()
        job = nil
    }

    // MARK: Per-session state

    struct Key: Equatable {
        let source: ObjectIdentifier
        let folder: String

        init(_ source: any FilesSource, _ folder: String) {
            self.source = ObjectIdentifier(source)
            self.folder = folder
        }
    }

    struct LogTarget: Equatable, Sendable {
        var repository: GitRepository
        var scope: GitLogScope
        var filter: String
        /// The branch shown in place of HEAD's (`FilesSession.logRef`).
        var ref: String? = nil
        var tagged = false
    }

    /// One selection's load: what it is for and, while it runs, its task.
    @MainActor final class Job {
        let key: String
        /// What the load read; nil makes the next sync read again.
        var input: AnyHashable?
        /// The load failed: the next tick clears `input`, so it is asked for again then and not on every sync.
        var failed = false
        var task: Task<Void, Never>?
        var timer: Task<Void, Never>?

        init(key: String, input: AnyHashable) {
            self.key = key
            self.input = input
        }
    }

    @MainActor final class Watch {
        weak var session: FilesSession?
        let id: UUID
        var source: (any FilesSource)?
        var host: String?
        var folder: String?
        var shows = false
        var prompted = false
        var armed = false
        var tab: FilesTab?
        /// Whether Commits showed at the last sync (`FilesSession.showsLog`).
        var logShown: Bool?

        /// The source and folder `session.git` answers for, while that answer holds (a prompt asks again).
        var resolved: Key?
        /// The source and folder `session.git` was last set for, kept while the same folder is asked again.
        var answered: Key?
        var resolving: Task<Void, Never>?
        var resolvingKey: Key?
        /// A folder whose resolution failed: asked again on the next tick, not on every change.
        var failed: Key?

        var statusDue = false
        /// Status reads failed in a row (at most `statusBackoff`), and the ticks still to skip before the next one.
        var statusFailures = 0
        var statusSkip = 0
        /// The repository the last status read was for, so a failing one is retried on the tick, not in a loop.
        var statusAttempt: GitRepository?
        var statusTask: Task<Void, Never>?
        var statusToken = 0
        var marks: GitMarks?
        var statusCache = GitStatusEnricher.Cache()

        var refsDue = false
        var refs: [GitRefRecord] = []
        /// HEAD's commit when the refs were read.
        var head: String?
        var pages: GitLogPages?
        var pagesTarget: LogTarget?
        var logAttempt: LogTarget?
        var logTarget: LogTarget?
        var logTask: Task<Void, Never>?
        var logToken = 0
        /// Quick retries since the last log read that answered.
        var logRetries = 0

        var changes: Job?
        var detail: Job?
        /// A commit's detail before it opens.
        var ahead: Job?
        var commit: Job?
        var signature: Job?

        var sizes: Job?
        var trunk: Job?
        /// Commits of a batch that failed, asked for one at a time, and those that failed alone.
        var sizedAlone: Set<String> = []
        var unsized: Set<String> = []
        /// The last read had no answer: the next waits for the tick.
        var sizesPaused = false

        init(session: FilesSession) {
            self.session = session
            id = session.id
        }
    }
}
