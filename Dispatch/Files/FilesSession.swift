import DispatchCore
import Foundation

/// Files-mode state of one terminal tab, keyed by the tab's UUID like `ChatSession`: it follows the tab
/// through moves, splits and host changes and is never written to disk. Every stored property lives
/// here; the list, preview and transfer code add behaviour in extensions.
@MainActor @Observable final class FilesSession: Identifiable {
    let id: UUID

    // Mode. `visible` and `ChatSession.showChat` are exclusive; `FilesCoordinator` keeps them so.
    var visible = false
    /// The mode files was entered from (the terminal or chat), where ⇧⌘F and ⇧⌘L go back to
    /// (`FilesCoordinator.leaveFiles`). Set as files shows; never saved.
    @ObservationIgnored var cameFrom: TabMode = .terminal
    /// The tab's content is in a window the user can see (its space selected, the window on screen), kept by
    /// `TerminalContentView` like `ChatSession.isPresented`. Listings refresh only while `visible && presented`.
    var presented = false
    /// The views presenting the tab: a moved tab's new view can appear before the old one disappears.
    @ObservationIgnored private var presenters: Set<UUID> = []
    /// Which files tab the tab last showed (F1a: each tab remembers).
    var tab: FilesTab = .files {
        // A narrow detail belongs to its list: another tab opens on its own list.
        didSet { if tab != oldValue { narrowDetail = false } }
    }

    // Root. Nil follows the shell's directory; a crumb or folder click pins it (F2a).
    var pinnedRoot: String?
    var availability: FilesAvailability = .loading
    var home: String?
    var hostLabel: String?

    // List.
    var listings: [String: FileListingState] = [:]
    /// Absolute paths of folders expanded in the outline.
    var expanded: Set<String> = []
    /// Absolute paths of selected rows.
    var selection: Set<String> = []
    /// The row keyboard navigation extends from.
    var anchor: String?
    var filter = ""
    /// Nil shows them (`FilesView.hiddenSetting`); the header's eye and ⇧⌘. set it for this tab.
    var showHidden: Bool?
    var sort: FilesSort = .name
    var sortDescending = false
    var lastRefresh: Date?
    /// Set while the host is offline: when the listings shown were last live.
    var staleSince: Date?

    // Preview.
    var preview: FilePreviewState? {
        didSet {
            guard oldValue !== preview else { return }
            // The editor belongs to its file; one with unsaved edits is never left without asking (`leaveEdit`).
            if let editor, editor.edit.path != preview?.path, !editor.edit.dirty { self.editor = nil }
            replacedPreview = oldValue.map(ObjectIdentifier.init)
            if preview == nil || drawnImage?.owner != replacedPreview { drawnImage = nil }
        }
    }
    /// The state `preview` last replaced, which `drawnImage` must have drawn to stand in for the new one.
    @ObservationIgnored private var replacedPreview: ObjectIdentifier?
    /// The picture the image preview last drew. Set by the pane, never observed: only a later selection reads it.
    @ObservationIgnored var drawnImage: FileImageHandoff?
    /// The picture of the image this selection replaced: the next image shows it until its own is decoded, so moving
    /// between two versions of a picture swaps them in one frame instead of blanking between them.
    var imageHandoff: FileImageHandoff? {
        guard let drawnImage, drawnImage.owner == replacedPreview else { return nil }
        return drawnImage
    }
    /// The previewed file while it is edited, in the preview's place (FilesSession+Edit.swift). Kept, with its unsaved
    /// edits, while the tab shows something else.
    var editor: FileEditor?
    /// The file's text is being read to edit it.
    var editorOpening = false
    /// Why the file could not be edited, until the alert that says so is closed.
    var editProblem: String?
    /// Unsaved edits are about to be left: asked first.
    var leaving: FileLeave?
    /// A new file whose name is being typed in the list.
    var newFile: NewFileDraft?
    /// The preview's wrap choice, for this tab; nil wraps.
    var previewWrap: Bool?
    /// The preview's line numbers choice, for this tab; nil shows them.
    var previewLineNumbers: Bool?
    /// The preview's source button (`</>`), for this tab and every Markdown file it shows; nil shows Markdown rendered.
    var previewRendered: Bool?
    /// The sections folded in rendered Markdown (`FileMarkdownDocument.Heading.id`), by the file's path: a file comes
    /// back as it was left while the tab shows others.
    var previewFolds: [String: Set<String>] = [:]
    /// A heading the rendered Markdown is to scroll to (the outline's choice); the view clears it once shown.
    var previewReveal: FileMarkdownReveal?
    /// The same for a file's source: the line its text scrolls to.
    var previewJump: FileTextJump?
    /// The preview's width as the divider left it on this tab; nil takes the last width chosen on any tab, else the
    /// default (`FilesCoordinator.previewPreference`, `FilesView.layout`). Kept while the view is too narrow for it,
    /// so the pane comes back at the width the user chose.
    var previewWidth: CGFloat?
    /// The header's views button and ⌥⌘P on this tab: one view at a time (true: the list, a chosen row's detail in its
    /// place) or the list with its detail beside or under it (false). Nil follows the layout (`FilesView.shape`: one at
    /// a time in a space of four panes or more, or where two do not fit the view's size). Either choice holds only where
    /// there is room for two (`canShowBoth`).
    var oneView: Bool?
    /// The view has room for the list and its detail together (`FilesView.fitsBoth`), as `FilesSplit` last laid it
    /// out: the views button shows only then.
    var canShowBoth = true
    /// Settings › Features › Files › Disable file previews, inverted: off, the Files tab's preview still shows and
    /// names the selected file, its kind, size and date from the listing, but reads none of it (`FilePreviewLoader`):
    /// no text, image, video or bytes.
    static var previews: Bool { TerminalRuntime.shared.preferences.filesPreviews }
    /// A view too narrow for two columns and too short to stack them has room for one (`splitNarrow`, as `FilesSplit`
    /// last laid it out, `FilesSplitShape.single`): a file's ⏎ or double click
    /// shows its preview in the list's place, the header's tab name turned into a button back to the
    /// list (or esc). Kept while the view is wide.
    var narrowDetail = false
    var splitNarrow = false
    /// One column shows a file in the list's place: its header goes back from it.
    var drilled: Bool { tab == .files && splitNarrow && narrowDetail }

    /// Back to the list on one column.
    func showList() {
        narrowDetail = false
        focusRequest = System.uuid()
    }
    // Transfers under the list (F2b, F2c).
    var transfers: [FileTransfer] = []

    // Git (F3a, F4a). The repository enclosing the root, resolved by the loader; the Commits tab reads everything else
    // from here and the git data layer writes it.
    var git: GitState = .loading {
        // The Commits tab exists only inside a repository: once the root is known to be outside one, the tab falls back
        // to Files in the same turn, so no frame shows a git tab over a folder that has none.
        didSet { if !canShow(tab) { tab = .files } }
    }
    /// The loader is resolving the repository of a new root while `git` still holds the last answer: the git tabs show
    /// a spinner rather than that repository's status and log as if they were this folder's.
    var gitResolving = false
    var status: GitStatus?
    /// Why the last status read failed (git's words, or the helper's), until one succeeds: the uncommitted changes'
    /// files say so in place of their list, with Try again.
    var statusError: String?
    /// The `GitChange.id` picked among the uncommitted changes' files, and its diff.
    var changesSelection: String?
    var changesDiff: GitDiffState?
    var diffMode: GitDiffMode = .diff
    var log: GitLog? { didSet { historyStamp &+= 1 } }
    /// Why the last log read failed, until one succeeds: Commits shows it in place of "Loading the log…".
    var logError: String?
    var logScope: GitLogScope = .branch
    /// The branch Commits shows in place of the checked-out one, by its full name (`refs/heads/feature`,
    /// `refs/remotes/origin/main`), read-only: nothing is checked out. Only with the branch scope; nil shows HEAD's.
    var logRef: String?
    /// Commits lists only the commits a tag names.
    var logTagged = false
    /// The repository's branches and tags as the log last read them: the filter menu's choices.
    var gitRefs: [GitRefRecord] = [] { didSet { historyStamp &+= 1 } }
    var logFilter = ""
    /// How many commits the Commits tab wants loaded (200 a page): the view raises it near the end of the list,
    /// the git data layer fills `log` up to it.
    var logWanted = GitLink.page
    /// The Commits filter (`GitLogFilterMenu`): which history shows and whether only tagged commits do. Another choice
    /// starts the log again from one page.
    func showLog(scope: GitLogScope, ref: String? = nil, tagged: Bool? = nil) {
        let ref = scope == .branch ? ref : nil, tagged = tagged ?? logTagged
        guard scope != logScope || ref != logRef || tagged != logTagged else { return }
        logScope = scope
        logRef = ref
        logTagged = tagged
        logWanted = GitLink.page
    }

    /// The log shows something other than the checked-out branch's whole history.
    var logFiltered: Bool { logScope != .branch || logRef != nil || logTagged }

    /// The hash selected in the Commits list (`uncommitted` for the uncommitted changes' row), its detail, the file
    /// picked there and that file's diff. Another commit leaves the file a one-column view had open (`narrowFile`) for
    /// that commit's files.
    var selectedCommit: String? {
        didSet {
            guard selectedCommit != oldValue else { return }
            fileOpened = false
            fileCursor = nil
            listsAllFiles = false
            commitPending = nil
            // Another commit opens on its files, none of them picked.
            commitFile = nil
        }
    }
    var commitDetail: GitCommitDetail?
    /// Why the selected commit's detail did not load; the loader tries again on its tick and on ⌘R.
    var commitDetailError: String?
    var commitFile: String?
    var commitDiff: GitDiffState?
    /// Signatures checked so far, by commit hash: the selected signed commit is checked once, and the log's rows keep
    /// what was found.
    var signatureChecks: [String: GitSignatureCheck] = [:]

    // What Commits shows of them (FilesSession+Commits.swift): read only while it shows.
    /// The picked file shows its diff; until then a commit's files only list.
    var fileOpened = false
    /// The keyboard's file among them (`GitChange.id`); nil while the keys step through the commits.
    var fileCursor: String?
    /// The picked commit lists all its files by folder, not the largest ones.
    var listsAllFiles = false
    /// Commits' sizes by hash, and the hashes of the rows in sight, whose sizes the loader reads.
    var commitSizes: [String: GitCommitSize] = [:]
    var sizesWanted: Set<String> = []
    /// The commit clicked, which opens once its files are read (`pick`), and one that may be next: both read ahead.
    var commitPending: String?
    var commitAhead: String?
    /// The details read, by hash: a commit does not change, so it opens at once another time.
    @ObservationIgnored var commitDetails: [String: GitCommitDetail] = [:]
    @ObservationIgnored var pendingTimer: Task<Void, Never>?
    /// Commits of main the log does not reach by itself (`GitHistory.split`).
    var trunkKnown: Set<String> = [] { didSet { historyStamp &+= 1 } }
    /// `history` as last split, and the count of changes to what it is made of.
    @ObservationIgnored var historyCache: (stamp: Int, value: GitHistory)?
    @ObservationIgnored private(set) var historyStamp = 0

    /// Bumped when the files view should take keyboard focus.
    var focusRequest: UUID?
    /// Bumped by Edit › Find (⌘F): the filter field takes it, or the preview's find when `previewFocused`.
    var findRequest: UUID?
    var previewFocused = false

    init(id: UUID) {
        self.id = id
    }

    var followsShell: Bool { pinnedRoot == nil }

    func setPresented(_ shown: Bool, by view: UUID) {
        if shown { presenters.insert(view) } else { presenters.remove(view) }
        if presented != !presenters.isEmpty { presented = !presenters.isEmpty }
    }

    var source: (any FilesSource)? { availability.source }

    /// Counting `path`'s size would be this Mac's first read of a place macOS guards with a consent prompt
    /// (`ProtectedFolders`): the folder preview then waits for Count size rather than raise the prompt on a selection.
    /// A place counts as allowed once this session listed something inside it, which macOS only allows once asked;
    /// each child of a place guarded child by child (a container, a volume) can never be known allowed that way.
    func countNeedsConsent(_ path: String) -> Bool {
        guard source?.endpoint.isLocal == true, let home else { return false }
        return ProtectedFolders.places(walking: path, home: home).contains { place in
            guard case .folder(let folder) = place else { return true }
            return !listings.contains { key, state in
                state.listing != nil && (key == folder || key.hasPrefix(folder + "/"))
            }
        }
    }

    /// The host a copy in was just refused on, because its grant has Files without Edit and copy in files: shown over the
    /// list while attempts keep coming (a drag hovering, ⌘V again), then gone (`FilesWriteRefusal`).
    var writeRefusal: String?
    /// Counts refused attempts without re-rendering: the overlay stays while it keeps changing.
    @ObservationIgnored private(set) var writeRefusals = 0

    func refuseWrite(host: String) {
        writeRefusals &+= 1
        if writeRefusal != host { writeRefusal = host }
    }

    /// Rows dragged within their own list without ⌥: shown over the list while the drag stays (`FilesWriteRefusal`),
    /// as Files copies and never moves.
    var moveRefused = false

    func refuseMove() {
        writeRefusals &+= 1
        if !moveRefused { moveRefused = true }
    }

    /// The folder the outline is rooted at: the pin, else the shell's directory, else home.
    func root(tabDirectory: String?) -> String? {
        if let pinnedRoot { return pinnedRoot }
        if let tabDirectory, !tabDirectory.isEmpty { return tabDirectory }
        return home
    }

    /// Whether dot-names show, from the tab's override or the setting.
    func showsHidden(default setting: Bool) -> Bool { showHidden ?? setting }

    /// Files always shows; Commits inside a repository, and while it is still being resolved: the loader resolves only
    /// once files shows, so ⇧⌘L on a tab that never showed files waits for the answer (and falls back
    /// to Files if there is no repository) rather than refusing. Where git cannot run (not installed on the host, left
    /// out of its grant, or refusing the folder, as for dubious ownership) they show too, to say why.
    func canShow(_ tab: FilesTab) -> Bool {
        switch git {
        case .repository, .loading, .unavailable: true
        case .none, .off: tab == .files
        }
    }

    /// Why git cannot run here: nil unless `git` is unavailable.
    var gitUnavailable: String? {
        if case .unavailable(let message) = git { return message }
        return nil
    }

    /// The mode button's menu, ⌃⌘3–4 or ⇧⌘L: the tab shows `tab` if it can, and the new tab's view takes the keyboard
    /// (the one that had it is gone).
    func select(_ tab: FilesTab) {
        guard canShow(tab), tab != self.tab else { return }
        self.tab = tab
        focusRequest = System.uuid()
    }

    /// Commits shows (its log and refs are read).
    var showsLog: Bool { tab == .commits }

    /// `selectedCommit` for the uncommitted changes' row: never a hash, which is hexadecimal.
    nonisolated static let uncommitted = GitHistory.uncommitted
    /// Commits shows the uncommitted changes as its selected commit: their files are the status's, the picked one is
    /// `changesSelection` and its diff `changesDiff`.
    var showsUncommitted: Bool { tab == .commits && selectedCommit == Self.uncommitted }

    /// The Commits list's rows in order: the uncommitted changes' row while it shows, then the loaded commits' hashes.
    var logRows: [String] {
        (logUncommitted > 0 ? [Self.uncommitted] : []) + (log?.commits ?? []).map(\.hash)
    }

    /// The Commits tab can be reached: inside a repository, or while it waits for the repository to resolve (outside one
    /// the tab has already fallen back to Files).
    var showsGitTabs: Bool { git.repository != nil || tab != .files }

    /// The uncommitted files: nil until the status is loaded inside a repository.
    var changedCount: Int? {
        guard git.repository != nil else { return nil }
        return status?.changedFiles
    }
}

extension GitStatus {
    /// The files the status lists as changed, each once (a file staged and changed again is one file), as Commits'
    /// uncommitted row counts them; ignored entries are not changes.
    var changedFiles: Int { Set(changes.lazy.filter { $0.kind != .ignored }.map(\.path)).count }
}
