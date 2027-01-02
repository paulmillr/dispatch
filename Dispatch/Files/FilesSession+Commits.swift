import DispatchCore
import Foundation

typealias GitHistoryRow = GitHistory.Row

// Commits' side of a tab: the history, the picked commit and its files.
extension FilesSession {
    /// The log in sections, for a whole branch's history: main's commits apart, and each tag's. A search's, the tagged
    /// commits' and every branch's stay one list.
    var history: GitHistory {
        // Read for the observation: the cache goes by their stamp.
        let commits = log?.commits ?? [], refs = gitRefs, known = trunkKnown
        if let historyCache, historyCache.stamp == historyStamp { return historyCache.value }
        var value = GitHistory(list: commits)
        if let log, log.linked, log.scope == .branch {
            let trunk = GitHistory.trunk(refs, shown: log.ref).flatMap { $0.itself ? nil : ($0.name, $0.tips) }
            value = GitHistory.split(commits, trunk: trunk, known: known)
        }
        historyCache = (historyStamp, value)
        return value
    }

    var historyRows: [GitHistoryRow] { history.rows(uncommitted: logUncommitted > 0) }

    /// The selection `step` rows on from the picked one, past the headings; the first (or last) with nothing picked. Nil
    /// where there is none.
    func historySelection(after step: Int) -> String? {
        let ids = (logUncommitted > 0 ? [Self.uncommitted] : []) + history.commits.map(\.hash)
        guard !ids.isEmpty else { return nil }
        guard let current = (commitPending ?? selectedCommit).flatMap({ ids.firstIndex(of: $0) }) else { return step > 0 ? ids.first : ids.last }
        let next = min(max(current + step, 0), ids.count - 1)
        return next == current ? nil : ids[next]
    }

    /// The picked commit's files (or the uncommitted ones), by folder; nil while they load.
    var overviewFiles: [GitChange]? {
        if showsUncommitted { return status.map { $0.changes.filter { $0.kind != .ignored } } }
        guard let detail = commitDetail, detail.commit.hash == selectedCommit else { return nil }
        return detail.files
    }

    /// The file whose diff shows, `GitChange.id` of `overviewFiles`.
    var openedFile: String? {
        guard fileOpened else { return nil }
        if showsUncommitted { return changesSelection }
        return commitFile.flatMap { path in overviewFiles?.first { $0.path == path }?.id }
    }

    /// Shows `file`'s diff; the one that shows closes.
    func toggleFile(_ file: GitChange) {
        if openedFile == file.id { return closeFile() }
        openFile(file)
    }

    func openFile(_ file: GitChange) {
        if showsUncommitted { changesSelection = file.id } else { commitFile = file.path }
        fileOpened = true
    }

    /// The picked commit's files as its list has them (`GitFilePreview`).
    var orderedFiles: [GitChange] { GitFilePreview.listed(overviewFiles ?? [], all: listsAllFiles) }

    /// The keyboard's file `delta` on, the first (or last) where it is on none; an open file's code goes with it.
    @discardableResult func stepFile(_ delta: Int) -> String? {
        let files = orderedFiles
        guard !files.isEmpty else { return nil }
        let current = (fileCursor ?? openedFile).flatMap { id in files.firstIndex { $0.id == id } }
        let next = files[current.map { min(max($0 + delta, 0), files.count - 1) } ?? (delta > 0 ? 0 : files.count - 1)]
        fileCursor = next.id
        if fileOpened, openedFile != next.id { openFile(next) }
        return next.id
    }

    func closeFile() {
        fileOpened = false
        commitFile = nil
    }

    /// The first selection, once what there is to pick from is known: the uncommitted changes, else the newest
    /// commit.
    func pickOverview() {
        guard selectedCommit == nil, commitPending == nil, log != nil, status != nil || statusError != nil else { return }
        pick(historySelection(after: 1))
    }

    /// The longest a commit waits for its files before it opens without them.
    static let pendingDelay = Duration.milliseconds(250)

    /// Opens a commit in one step: with its files, once they are read (`GitLoader.ahead`), the one open now staying until
    /// then. Nil folds it.
    func pick(_ id: String?) {
        if let id, id == commitPending { return }
        pendingTimer?.cancel()
        pendingTimer = nil
        guard let id, id != Self.uncommitted, id != selectedCommit, commitDetails[id] == nil else { return open(id) }
        commitPending = id
        pendingTimer = Task { [weak self] in
            do { try await System.sleep(for: Self.pendingDelay, "git.commit-pending") } catch { return }
            guard let self, commitPending == id else { return }
            open(id)
        }
    }

    /// The selection and its detail together, so that no frame has one without the other.
    func open(_ id: String?) {
        commitPending = nil
        selectedCommit = id
        guard let id, let detail = commitDetails[id] else { return }
        if commitDetailError != nil { commitDetailError = nil }
        if commitDetail != detail { commitDetail = detail }
    }

    /// A commit's size once it is read, the uncommitted changes' from the status.
    func size(of id: String) -> GitCommitSize? {
        if id == Self.uncommitted { return status.map { GitCommitSize($0.changes.filter { $0.kind != .ignored }) } }
        return commitSizes[id]
    }
}
