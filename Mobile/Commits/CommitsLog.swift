import DispatchCore
import Foundation
import Observation

/// One tab's Commits mode: the log page by page and in sections, the filters, the sizes of the commits in sight, the one
/// unfolded in the list, and the commits' files, diffs and signature checks. Reads go through `CommitsQueries` on the tab's repository; nothing
/// is written. A refresh (showing the mode, pull to refresh, the branch changing, a new connection) reads the refs and
/// HEAD again and starts the pages over only when either moved, as the Mac's loader does; whether the work tree has
/// changes is read beside it and never holds up the log.
@MainActor @Observable
final class CommitsLog {
    enum Phase: Equatable {
        /// Nothing asked yet.
        case idle
        /// The first page is being read.
        case loading
        case loaded
        /// Nothing could be read; what was shown before stays shown (`commits`), this says why there is nothing.
        case failed(String)
    }

    /// What an unfolded commit lists: loading, its files, or why not.
    enum Detail: Equatable {
        case loading
        case loaded(GitCommitDetail)
        case failed(String)
    }

    /// A commit file's diff or source (the file screen): loading, the text, or why not.
    enum Text: Equatable {
        case loading
        case diff(GitDiff)
        case source(String)
        case failed(String)
    }

    /// What Copy patch did.
    enum Patch: Equatable {
        case copied
        /// Longer than the helper gives at once: this much of it, whole lines, was copied.
        case cut(bytes: Int)
        case failed(String)
    }

    /// Pages a client-side filter (Signed only, an author's log searched by subject) loads by itself before it waits
    /// for Load more: such a filter may match nothing in the whole history.
    static let automaticPages = 5
    /// Commits opened whose files are kept, and the bytes of diffs and sources kept, most recently used first.
    static let keptDetails = 40
    static let keptTextBytes = 4 << 20

    private(set) var phase: Phase = .idle
    /// The loaded log (refs merged), newest first.
    private(set) var commits: [GitCommit] = [] { didSet { stamp &+= 1 } }
    private(set) var exhausted = false
    /// A further page is being read.
    private(set) var loadingMore = false
    /// Pages read by themselves since the filter changed or Load more was tapped (`automaticPages`).
    private(set) var automatic = 0
    /// A read after the first failed: the rows stay, this is what the footer says.
    private(set) var stale: String?
    /// HEAD's commit (the current branch's tip, or a detached HEAD).
    private(set) var head: String?
    /// The work tree has changes: the "Not committed" row.
    private(set) var uncommitted = false
    /// Whether the work tree has changes is known, or could not be read.
    private(set) var statusRead = false
    /// How much is not committed, as the refresh's status counted it.
    private(set) var uncommittedSize: GitCommitSize?
    /// How much each commit changed, by hash: those of the rows that were in sight (`appeared`).
    private(set) var sizes: [String: GitCommitSize] = [:]
    /// Main's commits read apart from the log, for a main that went on since the branch left it.
    private(set) var trunkKnown: Set<String> = [] { didSet { stamp &+= 1 } }
    /// The commit unfolded in the list, by its full hash, or `GitHistory.uncommitted`.
    private(set) var picked: String?
    /// The commit tapped, which unfolds once its files are read (`pick`).
    private(set) var pending: String?
    /// The unfolded commit lists all its files, not the first few.
    var listsAll = false

    /// This branch's history or every ref's.
    var scope: GitLogScope = .branch { didSet { if scope != oldValue { stamp &+= 1; restart() } } }
    /// The search (subjects, messages and authors, `--grep` and `--author`), as applied.
    private(set) var search = "" { didSet { stamp &+= 1 } }
    /// One author's commits only (`--author`); the search then narrows them by subject.
    var author: String? { didSet { if author != oldValue { stamp &+= 1; restart() } } }
    /// Only commits whose headers carry a signature.
    var signedOnly = false { didSet { if signedOnly != oldValue { stamp &+= 1; automatic = 0 } } }
    /// The search field shows in the bar.
    var searching = false
    /// What the search field holds; applied after a pause (`apply`).
    var draft = ""

    private(set) var details: [String: Detail] = [:]
    /// Signatures checked (`verify-commit`), by hash.
    private(set) var checks: [String: GitSignatureCheck] = [:]
    /// Signed commits whose check got no answer: their chip says so and offers to check again.
    private(set) var unanswered: Set<String> = []
    private(set) var texts: [String: Text] = [:]

    @ObservationIgnored private(set) var queries: CommitsQueries?
    @ObservationIgnored private var pages: GitLogPages?
    private var refs: [GitRefRecord] = [] { didSet { stamp &+= 1 } }
    @ObservationIgnored private var wanted = GitLink.page
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var token = 0
    @ObservationIgnored private var statusToken = 0
    @ObservationIgnored private var verifying: Set<String> = []
    @ObservationIgnored private var detailOrder: [String] = []
    @ObservationIgnored private var textOrder: [String] = []
    @ObservationIgnored private let graphs = CommitsGraphCache()
    /// Moves on with anything the sections are made of.
    @ObservationIgnored private var stamp = 0
    @ObservationIgnored private var historyCache: (stamp: Int, value: GitHistory)?
    /// The rows in sight without a size, the read of some, and the commits git gave none for.
    @ObservationIgnored private var sizesWanted: Set<String> = []
    @ObservationIgnored private var sizing: Task<Void, Never>?
    @ObservationIgnored private var sizedAlone: Set<String> = []
    @ObservationIgnored private var unsized: Set<String> = []
    @ObservationIgnored private var sizesPaused = false
    @ObservationIgnored private var trunkRead: (key: String, task: Task<Void, Never>)?
    @ObservationIgnored private var pendingTimer: Task<Void, Never>?
    /// A commit to unfold once the log is read (`pick` before that), by any part of its hash's start.
    @ObservationIgnored private var pickLater: String?
    /// The iPad unfolded its first commit: one folded since stays folded (`pickFirst`).
    @ObservationIgnored private var pickedFirst = false

    init() {}

    /// The repository to read: a different one forgets everything read from the last.
    func attach(_ queries: CommitsQueries?) {
        guard let queries else { self.queries = nil; return }
        // A new connection to the same repository keeps what shows; the refresh it brings checks it.
        if let current = self.queries, current.root == queries.root, current.host == queries.host {
            self.queries = queries
            sizesPaused = false
            return
        }
        let first = self.queries == nil
        self.queries = queries
        if !first || !commits.isEmpty {
            commits = []; details = [:]; checks = [:]; unanswered = []; texts = [:]; pages = nil; refs = []; head = nil
            detailOrder = []; textOrder = []
            exhausted = false; stale = nil; phase = .idle; uncommitted = false; statusRead = false; automatic = 0
            sizing?.cancel(); trunkRead?.task.cancel(); pendingTimer?.cancel()
            sizing = nil; trunkRead = nil; pendingTimer = nil
            sizes = [:]; sizesWanted = []; sizedAlone = []; unsized = []; sizesPaused = false; uncommittedSize = nil
            trunkKnown = []; picked = nil; pending = nil; listsAll = false; pickedFirst = false
        }
    }

    // MARK: The log

    /// The rows shown: the loaded log, with Signed only and (for one author's log) the search by subject applied.
    var shown: [GitCommit] {
        var rows = commits
        if signedOnly { rows = rows.filter { $0.signature != nil } }
        let text = search.trimmingCharacters(in: .whitespacesAndNewlines)
        if author != nil, !text.isEmpty { rows = rows.filter { $0.subject.localizedCaseInsensitiveContains(text) } }
        return rows
    }

    /// Whether a filter narrows the log: the graph then draws each commit alone (`GitGraph.layout(linked:)`).
    var filtered: Bool { signedOnly || author != nil || !search.trimmingCharacters(in: .whitespaces).isEmpty }

    /// A filter the phone applies to the loaded pages (not git): pages may hold none of what it keeps.
    var filteredHere: Bool { signedOnly || (author != nil && !search.trimmingCharacters(in: .whitespaces).isEmpty) }

    /// Pages remain, and the list stops asking for them by itself until Load more.
    var paused: Bool { !exhausted && filteredHere && automatic >= Self.automaticPages }

    /// The authors the filter menu offers: the loaded log's, most commits first, at most `limit`.
    func authors(limit: Int = 8) -> [String] {
        var counts: [String: Int] = [:]
        for commit in commits { counts[commit.author, default: 0] += 1 }
        if let author, counts[author] == nil { counts[author] = 0 }
        return counts.sorted { ($0.value, $1.key) > ($1.value, $0.key) }.prefix(limit).map(\.key)
    }

    /// The log in sections, for the branch's whole history: main's commits apart, and each tag's. A filter's and every
    /// branch's stay one list.
    var history: GitHistory {
        // Read for the observation: the cache goes by their stamp.
        let shown = shown, refs = refs, known = trunkKnown, sections = sectioned
        if let historyCache, historyCache.stamp == stamp { return historyCache.value }
        var value = GitHistory(list: shown)
        if sections {
            value = GitHistory.split(shown, trunk: GitHistory.trunk(refs).flatMap { $0.itself ? nil : ($0.name, $0.tips) }, known: known)
        }
        historyCache = (stamp, value)
        return value
    }

    /// The rows follow parent to child down the checked-out branch: they have sections.
    var sectioned: Bool { !filtered && scope == .branch }

    /// The graph of the history's rows (laid out again only when they change), for a list with room for `maxLanes`; none
    /// under a filter, whose rows do not follow parent to child.
    func graph(maxLanes: Int) -> CommitsGraph {
        guard !filtered else { return CommitsGraph() }
        let commits = history.commits
        return graphs.graph(commits, head: head ?? (scope == .branch ? commits.first?.hash : nil), uncommitted: uncommitted, maxLanes: maxLanes)
    }

    /// The search after the pause: the log starts over with it.
    func apply(_ text: String) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard text != search else { return }
        search = text
        restart()
    }

    /// Closes the search field and drops its filter.
    func endSearch() {
        searching = false
        draft = ""
        apply("")
    }

    /// Reads the refs, HEAD and the work tree's state; the pages start over when the refs or HEAD moved (or none
    /// were read yet), else the loaded ones stay. Returns once the log answered.
    func refresh() async {
        sizesPaused = false
        readStatus()
        await read(fresh: false)
    }

    /// More rows: the next page, once the last one asked has come. `automatic` (the end of the list in sight) counts
    /// against a client-side filter's `automaticPages`; Load more (`automatic` false) starts that count again.
    func more(automatic: Bool = true) {
        guard !exhausted, !loadingMore, phase == .loaded, task == nil else { return }
        if automatic {
            if filteredHere {
                guard self.automatic < Self.automaticPages else { return }
                self.automatic += 1
            }
        } else {
            self.automatic = 0
        }
        wanted = max(wanted, commits.count) + GitLink.page
        loadingMore = true
        task = Task { await self.read(fresh: false, more: true) }
    }

    /// A filter or the scope changed: the pages start over (the rows stay until the new ones answer).
    private func restart() {
        pages = nil
        wanted = GitLink.page
        automatic = 0
        task?.cancel()
        task = Task { await self.read(fresh: true) }
    }

    /// Whether the work tree has changes, beside the log: the uncommitted row comes when it answers.
    private func readStatus() {
        guard let queries else { return }
        statusToken += 1
        let token = statusToken
        Task {
            let status = try? await queries.queries.status()
            guard token == self.statusToken, self.queries?.root == queries.root else { return }
            defer { if !statusRead { statusRead = true } }
            guard let status else { return }
            let listed = status.changes, changes = !listed.isEmpty || status.truncated
            let size = changes ? GitCommitSize(listed) : nil
            if size != uncommittedSize { uncommittedSize = size }
            if changes != uncommitted { uncommitted = changes }
        }
    }

    private func read(fresh: Bool, more: Bool = false) async {
        guard let queries else { return }
        token += 1
        let token = token
        if commits.isEmpty, phase != .loaded { phase = .loading }
        let scope = scope, search = search, author = author, wanted = wanted
        let base = fresh ? nil : pages, knownRefs = refs, knownHead = head
        let result = await Self.load(queries, scope: scope, search: search, author: author, base: base,
                                     refs: knownRefs, head: knownHead, wanted: wanted, checkRefs: !more)
        guard token == self.token else { return }
        task = nil
        loadingMore = false
        switch result {
        case .success(let read):
            if refs != read.refs { refs = read.refs }
            head = read.head
            pages = read.pages
            let merged = GitRefs.merge(read.pages.commits, refs: read.refs)
            if merged != commits { commits = merged }
            exhausted = read.pages.exhausted
            stale = nil
            phase = .loaded
            if read.moved {
                // A commit, checkout or fetch: the chips of the commits opened may have changed too.
                for (hash, detail) in details {
                    if case .loaded(let loaded) = detail { details[hash] = .loaded(GitRefs.merge(loaded, refs: read.refs)) }
                }
            }
            readTrunk()
            readSizes()
            if let id = pickLater {
                pickLater = nil
                pick(commits.first { $0.hash.hasPrefix(id) }?.hash)
            }
        case .failure(.cancelled):
            // Replaced or given up: what shows stays as it was.
            if phase == .loading, commits.isEmpty { phase = .idle }
        case .failure(let error):
            if commits.isEmpty { phase = .failed(error.message) } else { stale = error.message }
        }
    }

    private struct Read: Sendable {
        var pages: GitLogPages
        var refs: [GitRefRecord]
        var head: String?
        var moved: Bool
    }

    private nonisolated static func load(_ commits: CommitsQueries, scope: GitLogScope, search: String, author: String?,
                                         base: GitLogPages?, refs: [GitRefRecord], head: String?, wanted: Int,
                                         checkRefs: Bool) async -> Result<Read, CommitsError> {
        let queries = commits.queries
        do throws(GitError) {
            let (current, tip) = checkRefs ? try await queries.branches() : (refs, head)
            let moved = current != refs || tip != head
            var pages: GitLogPages
            if let base, !moved {
                pages = base
            } else {
                pages = GitLogPages(scope: scope, filter: author == nil ? search : "", tip: tip)
                if let author { pages.queries = [GitLogPages.Query(match: .author(author))] }
            }
            let loaded = base?.queries.map(\.commits.count).max() ?? 0
            try await pages.fill(max(wanted, loaded), with: queries)
            return .success(Read(pages: pages, refs: current, head: tip, moved: moved))
        } catch {
            return .failure(CommitsError(error, host: commits.host))
        }
    }

    // MARK: Around the log

    /// How much a commit changed, once it is read.
    func size(_ id: String) -> GitCommitSize? { id == GitHistory.uncommitted ? uncommittedSize : sizes[id] }

    /// A commit's row came in sight: its size is read, with those of the rows around it.
    func appeared(_ hash: String) {
        guard sizes[hash] == nil, !unsized.contains(hash) else { return }
        sizesWanted.insert(hash)
        readSizes()
    }

    func disappeared(_ hash: String) { sizesWanted.remove(hash) }

    /// The sizes of the rows in sight, a batch in one git process, kept by hash. A batch that fails (one commit too large
    /// for the helper's deadline) is asked for one by one, and the commit that fails alone not again; without an answer
    /// nothing is asked until the next refresh.
    private func readSizes() {
        guard sizing == nil, !sizesPaused, !sizesWanted.isEmpty, let queries else { return }
        sizing = Task {
            // Rows come in sight one by one, and a flung list's are gone again.
            try? await Task.sleep(for: .milliseconds(80))
            guard !Task.isCancelled else { return }
            let wanted = sizesWanted.filter { sizes[$0] == nil && !unsized.contains($0) }.sorted()
            let together = wanted.filter { !sizedAlone.contains($0) }
            let batch = Array(together.isEmpty ? wanted.prefix(1) : together.prefix(GitQueries.sizesLimit))
            guard !batch.isEmpty else { sizing = nil; return }
            let result: Result<[String: GitCommitSize], GitError>
            do throws(GitError) { result = .success(try await queries.queries.sizes(batch)) } catch { result = .failure(error) }
            guard !Task.isCancelled else { return }
            sizing = nil
            var read: [String: GitCommitSize] = [:]
            switch result {
            case .success(let found): read = found
            case .failure(.source), .failure(.unavailable), .failure(.notRepository):
                sizesPaused = true
                return
            case .failure: break
            }
            if !read.isEmpty { sizes.merge(read) { _, new in new } }
            let left = batch.filter { read[$0] == nil }
            if batch.count > 1 { sizedAlone.formUnion(left) } else { unsized.formUnion(left) }
            sizesWanted.subtract(read.keys)
            readSizes()
        }
    }

    /// Main's history read up to where it meets the log, this many pages at most.
    static let trunkPages = 5

    /// A main that went on since the branch left it stands at a commit this log does not hold: its own newest commits are
    /// read, until they reach one that it does.
    private func readTrunk() {
        guard sectioned, let queries, let trunk = GitHistory.trunk(refs), !trunk.itself else { return }
        let key = ([commits.first?.hash ?? "", String(commits.count)] + trunk.tips).joined(separator: " ")
        guard trunkRead?.key != key else { return }
        trunkRead?.task.cancel()
        let loaded = Set(commits.map(\.hash)), missing = trunk.tips.filter { !loaded.contains($0) && !trunkKnown.contains($0) }
        trunkRead = (key, Task {
            var known: Set<String> = []
            do throws(GitError) {
                for tip in missing {
                    for page in 0..<Self.trunkPages {
                        let read = try await queries.queries.log(scope: .branch, skip: page * GitLink.page, count: GitLink.page, from: tip)
                        let hashes = read.commits.map(\.hash)
                        known.formUnion(hashes)
                        if read.exhausted || hashes.contains(where: loaded.contains) { break }
                    }
                }
            } catch {
                // The next refresh asks again; the history stays one list until then.
                if !Task.isCancelled { trunkRead = nil }
            }
            guard !Task.isCancelled, !known.isSubset(of: trunkKnown) else { return }
            trunkKnown.formUnion(known)
        })
    }

    // MARK: The unfolded commit

    /// The longest a commit waits for its files before it unfolds without them.
    static let pendingDelay = Duration.milliseconds(250)

    /// Unfolds a commit in one step: with its files, once they are read, the one open now staying until then. Nil folds
    /// it. Before the log is read it waits for it.
    func pick(_ id: String?) {
        pendingTimer?.cancel()
        pendingTimer = nil
        pending = nil
        guard let id else {
            picked = nil
            pickLater = nil
            return
        }
        pickedFirst = true
        guard id != GitHistory.uncommitted else { return unfold(id) }
        guard phase == .loaded else { pickLater = id; return }
        if case .loaded? = details[id] { unfold(id) } else {
            pending = id
            pendingTimer = Task {
                try? await Task.sleep(for: Self.pendingDelay)
                if !Task.isCancelled, pending == id { unfold(id) }
            }
        }
        Task {
            await open(id)
            // Given up: the row stays as it was.
            if pending == id { if details[id] == nil { pending = nil } else { unfold(id) } }
        }
    }

    private func unfold(_ id: String) {
        pendingTimer?.cancel()
        pendingTimer = nil
        pending = nil
        if picked != id { listsAll = false }
        picked = id
    }

    /// The first commit unfolded where there is room for it and the history (an iPad): the uncommitted changes, else the
    /// newest. Once: folded, it stays so.
    func pickFirst() {
        guard !pickedFirst, picked == nil, pending == nil, pickLater == nil, phase == .loaded, statusRead, !filtered else { return }
        guard let first = uncommitted ? GitHistory.uncommitted : history.commits.first?.hash else { return }
        pick(first)
    }

    // MARK: A commit

    /// The commit as the log has it (with its raw headers), else as its detail read it.
    func commit(_ hash: String) -> GitCommit? {
        let row = commits.first { $0.hash.hasPrefix(hash) }
        guard case .loaded(let detail)? = details[row?.hash ?? hash] ?? details.first(where: { $0.key.hasPrefix(hash) })?.value
        else { return row }
        var commit = detail.commit
        if let row {
            commit.refs = row.refs
            commit.signature = commit.signature ?? row.signature
            commit.zone = commit.zone ?? row.zone
            commit.committer = commit.committer ?? row.committer
        }
        return commit
    }

    func detail(_ hash: String) -> Detail? {
        details[hash] ?? details.first(where: { $0.key.hasPrefix(hash) })?.value
    }

    /// Reads the commit's files (once, again after a failure) and checks a signed commit's signature.
    func open(_ hash: String) async {
        guard let queries else { return }
        if case .loaded(let detail)? = detail(hash) {
            touchDetail(detail.commit.hash)
            return verify(detail.commit)
        }
        if case .loading? = details[hash] { return }
        details[hash] = .loading
        do throws(GitError) {
            let detail = GitRefs.merge(try await queries.queries.commit(hash), refs: refs)
            keep(detail, asked: hash)
            verify(detail.commit)
        } catch {
            let failure = CommitsError(error, host: queries.host)
            details[hash] = failure == .cancelled ? nil : .failed(failure.message)
        }
    }

    private func keep(_ detail: GitCommitDetail, asked hash: String) {
        details[hash] = .loaded(detail)
        if detail.commit.hash != hash { details[detail.commit.hash] = .loaded(detail) }
        touchDetail(detail.commit.hash)
        touchDetail(hash)
        while detailOrder.count > Self.keptDetails {
            let oldest = detailOrder.removeFirst()
            details[oldest] = nil
        }
    }

    private func touchDetail(_ hash: String) {
        detailOrder.removeAll { $0 == hash }
        detailOrder.append(hash)
    }

    /// A signed commit's verdict, read beside its files: gpg can take a moment. No answer is kept as unchecked, with
    /// `unanswered` marking it for `checkAgain`.
    private func verify(_ commit: GitCommit) {
        guard let kind = commit.signature, checks[commit.hash] == nil, !verifying.contains(commit.hash), let queries else { return }
        verifying.insert(commit.hash)
        Task {
            let check = await queries.queries.verify(commit.hash)
            verifying.remove(commit.hash)
            if let check {
                unanswered.remove(commit.hash)
                checks[commit.hash] = check
            } else {
                unanswered.insert(commit.hash)
                checks[commit.hash] = GitSignatureCheck(verdict: .unchecked("\(queries.host) did not answer"), kind: kind)
            }
        }
    }

    /// Checks a signature that got no answer again.
    func checkAgain(_ hash: String) {
        guard unanswered.contains(hash), let commit = commit(hash) else { return }
        unanswered.remove(commit.hash)
        checks[commit.hash] = nil
        verify(commit)
    }

    static func textKey(_ hash: String, _ path: String, source: Bool) -> String { "\(source ? "s" : "d"):\(hash):\(path)" }

    func text(_ hash: String, path: String, source: Bool) -> Text? { texts[Self.textKey(hash, path, source: source)] }

    /// Reads a file's diff in the commit, or (`source`) the file as the commit left it. The texts kept are bounded
    /// (`keptTextBytes`), the oldest read going first.
    func read(_ commit: GitCommit, path: String, oldPath: String?, source: Bool) async {
        guard let queries else { return }
        let key = Self.textKey(commit.hash, path, source: source)
        switch texts[key] {
        case .loading?: return
        case .diff?, .source?:
            textOrder.removeAll { $0 == key }
            textOrder.append(key)
            return
        case .failed?, nil: break
        }
        texts[key] = .loading
        do throws(GitError) {
            texts[key] = source ? .source(try await queries.queries.commitSource(commit, path: path, oldPath: oldPath))
                                : .diff(try await queries.queries.commitDiff(commit, path: path, oldPath: oldPath))
            textOrder.removeAll { $0 == key }
            textOrder.append(key)
            trimTexts(keeping: key)
        } catch {
            let failure = CommitsError(error, host: queries.host)
            texts[key] = failure == .cancelled ? nil : .failed(failure.message)
        }
    }

    private func trimTexts(keeping key: String) {
        func size(_ text: Text?) -> Int {
            switch text {
            case .diff(let diff)?: diff.text.utf8.count
            case .source(let source)?: source.utf8.count
            default: 0
            }
        }
        var total = textOrder.reduce(0) { $0 + size(texts[$1]) }
        while total > Self.keptTextBytes, let oldest = textOrder.first, oldest != key {
            total -= size(texts[oldest])
            texts[oldest] = nil
            textOrder.removeFirst()
        }
    }

    /// Copy patch: the commit's patch as its files are listed, onto the pasteboard by `copy`.
    func copyPatch(_ hash: String, copy: (String) -> Void) async -> Patch {
        guard let queries, let commit = commit(hash) else { return .failed("The commit is not read yet") }
        do throws(CommitsError) {
            let (text, truncated) = try await queries.patch(commit)
            copy(text)
            return truncated ? .cut(bytes: text.utf8.count) : .copied
        } catch .cancelled {
            return .failed("Cancelled")
        } catch {
            return .failed(error.message)
        }
    }
}

/// The history's graph: each row's lanes by its commit's hash (the uncommitted changes' by `GitHistory.uncommitted`), none
/// where the rows do not follow parent to child.
struct CommitsGraph: Equatable {
    var rows: [String: GitGraph.Row] = [:]
    var lanes = 1
}

/// The graph of the shown rows, laid out again only when they (each commit and its parents, in order), HEAD, the
/// uncommitted row or the room change.
@MainActor final class CommitsGraphCache {
    private struct Key: Equatable {
        var rows: Int
        var count: Int
        var head: String?
        var uncommitted: Bool
        var maxLanes: Int
    }

    private var key: Key?
    private var value = CommitsGraph()

    static func fingerprint(_ commits: [GitCommit]) -> Int {
        var hasher = Hasher()
        for commit in commits {
            hasher.combine(commit.hash)
            hasher.combine(commit.parents)
        }
        return hasher.finalize()
    }

    func graph(_ commits: [GitCommit], head: String?, uncommitted: Bool, maxLanes: Int) -> CommitsGraph {
        let key = Key(rows: Self.fingerprint(commits), count: commits.count, head: head, uncommitted: uncommitted, maxLanes: maxLanes)
        if key != self.key {
            self.key = key
            let graph = GitGraph.layout(commits, head: head, uncommitted: uncommitted, maxLanes: maxLanes)
            value = CommitsGraph(rows: Dictionary(zip(commits.map(\.hash), graph.rows), uniquingKeysWith: { first, _ in first }),
                                 lanes: max(1, graph.lanes))
            value.rows[GitHistory.uncommitted] = graph.top
        }
        return value
    }
}

/// Every tab's Commits mode state, by host and tab key, so the list and the commits pushed from it share one log. The
/// last `limit` tabs used are kept; one let go while a screen still holds it comes back when its tab asks again.
@MainActor final class MobileCommits {
    struct Key: Hashable {
        let host: UUID
        let tab: String
    }

    private struct Held {
        weak var log: CommitsLog?
    }

    /// The tab's repository to read, nil while there is none to read (no helper with `git.read`, no repository yet).
    var queries: @MainActor (TabRef) -> CommitsQueries? = { _ in nil }
    let limit: Int
    private var logs: [Key: CommitsLog] = [:]
    private var used: [Key] = []
    private var released: [Key: Held] = [:]

    init(limit: Int = 8) { self.limit = limit }

    /// The tab's log if Commits holds one; never makes it or moves it up the reuse order (a tab's name reads it).
    func existing(_ tab: TabRef) -> CommitsLog? { logs[Key(host: tab.host, tab: tab.key)] }

    func log(_ tab: TabRef) -> CommitsLog {
        let key = Key(host: tab.host, tab: tab.key)
        used.removeAll { $0 == key }
        used.append(key)
        if let log = logs[key] { return log }
        let log = released.removeValue(forKey: key)?.log ?? CommitsLog()
        logs[key] = log
        while used.count > limit {
            let oldest = used.removeFirst()
            if let log = logs.removeValue(forKey: oldest) { released[oldest] = Held(log: log) }
        }
        released = released.filter { $0.value.log != nil }
        return log
    }
}
