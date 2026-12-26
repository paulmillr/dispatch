import DispatchCore
import Foundation
import UniformTypeIdentifiers

/// Where the tab was going when it met unsaved edits, waiting for the answer (`FilesSession.answerLeave`).
struct FileLeave {
    let name: String
    /// Save is offered: not while the file on disk is a question of its own, or its host is away.
    let savable: Bool
    let go: @MainActor () -> Void
}

/// New File: the folder it goes in, and why the name typed last did not do.
struct NewFileDraft: Equatable {
    let folder: String
    var problem: String?
    var creating = false
}

// Editing the previewed file. It starts only when asked (the pencil, ⌘E), writes only when asked (Save, ⌘S), and
// everything that would take the file from the preview goes through `leaveEdit`.
extension FilesSession {
    enum EditAccess: Equatable {
        case allowed
        /// The pencil shows, off, and says why.
        case refused(String)
        /// Nothing here is text: no pencil.
        case none
    }

    /// Whether the previewed file can be edited.
    var editAccess: EditAccess {
        guard let preview, Self.previews else { return .none }
        switch preview.kind {
        case .text, .markdown: break
        case .tooLarge: return .refused(FileEdit.tooLarge)
        default: return .none
        }
        guard let source else { return .refused("\(hostLabel ?? "The host") is not connected") }
        guard !source.readOnly else {
            return .refused("Edit and copy in files is off for this host. Turn it on under Settings › Hosts, then reconnect.")
        }
        return .allowed
    }

    /// Whether the list's menu offers Edit on `row`: a file that may be text, on a host that takes writes. What only
    /// reading it tells (its bytes, its longest line) the editor says as it opens.
    func canEdit(_ row: FilesRow) -> Bool {
        guard let entry = row.entry, entry.kind != .directory, !row.isDirectory, Self.previews, editConnected else { return false }
        if preview?.path == row.id {
            switch preview?.kind {
            case .loading?: break
            default: return editAccess == .allowed || editor?.edit.path == row.id
            }
        }
        guard entry.size <= FileEdit.limit else { return false }
        let type = UTType(filenameExtension: (row.title as NSString).pathExtension)
        // SVG is an image and text.
        return type.map { type in
            type.conforms(to: .text) || type.conforms(to: .svg)
                || ![UTType.image, .audiovisualContent, .archive, .pdf, .executable].contains { type.conforms(to: $0) }
        } ?? true
    }

    /// The list's Edit: `row` in the preview, and at once in the editor.
    func edit(_ row: FilesRow) {
        guard canEdit(row) else { return }
        if editor?.edit.path == row.id {
            if splitNarrow { narrowDetail = true }
            return
        }
        leaveEdit { [weak self] in
            guard let self, !editorOpening else { return }
            selection = [row.id]
            anchor = row.id
            showPreview(row.id, entry: row.entry)
            if splitNarrow { narrowDetail = true }
            openEditor(row.id)
        }
    }

    /// The source, while it is still the host the edit began on: a tab whose shell moved on to another host never
    /// writes a file there.
    private func editSource() -> @MainActor () -> (any FileEditSource)? {
        let local = source?.endpoint.isLocal, host = source?.hostLabel
        return { [weak self] in
            guard let source = self?.source, source.endpoint.isLocal == local, source.hostLabel == host else { return nil }
            return source
        }
    }

    /// The edited file's host answers, and saving there is still allowed.
    var editConnected: Bool { source.map { !$0.readOnly } == true }

    /// ⌘E and the pencil: the previewed file's text, read again whole, in the preview's place.
    func startEdit() {
        guard editor == nil, !editorOpening, editAccess == .allowed, let path = preview?.path else { return }
        openEditor(path)
    }

    private func openEditor(_ path: String) {
        editorOpening = true
        let source = editSource()
        Task { @MainActor [weak self] in
            let opened: Result<FileEdit, any Error>
            do { opened = .success(try await FileEdit.open(path, source: source)) } catch { opened = .failure(error) }
            guard let self else { return }
            editorOpening = false
            // Another file was selected meanwhile.
            guard preview?.path == path, editor == nil else { return }
            switch opened {
            case .success(let edit): editor = FileEditor(edit)
            case .failure(let error): editProblem = (error as? FilesSourceError)?.message ?? error.localizedDescription
            }
        }
    }

    /// ⌘E again: starts editing, or goes back to the preview.
    func toggleEdit() {
        if editor == nil { startEdit() } else { finishEdit() }
    }

    /// Done and Cancel: back to the preview, asking first about unsaved edits.
    func finishEdit() { leaveEdit { [weak self] in self?.previewFocused = true } }

    /// ⌘S and Save.
    func saveEdit() {
        Task { @MainActor [weak self] in await self?.saveNow() }
    }

    @discardableResult func saveNow() async -> Bool {
        guard let editor else { return true }
        let saved = await editor.edit.save()
        showSaved(editor.edit)
        return saved
    }

    /// The preview under the editor is the file as it now is, so leaving the editor shows no older text first.
    private func showSaved(_ edit: FileEdit) {
        guard let preview, preview.path == edit.path, let revision = edit.revision, preview.revision != revision else { return }
        switch preview.kind {
        case .text(_, let language): preview.kind = .text(edit.saved, language: language)
        case .markdown: preview.kind = .markdown(edit.saved)
        default: return
        }
        preview.revision = revision
    }

    /// Runs `go` once nothing unsaved stands in its way: at once, or after the answer to the question.
    func leaveEdit(then go: @escaping @MainActor () -> Void) {
        guard let editor else { return go() }
        guard editor.edit.dirty else {
            self.editor = nil
            return go()
        }
        leaving = FileLeave(name: editor.edit.name, savable: editor.edit.savable && editConnected, go: go)
    }

    enum LeaveAnswer { case save, discard, cancel }

    func answerLeave(_ answer: LeaveAnswer) {
        guard let leaving else { return }
        self.leaving = nil
        switch answer {
        case .cancel:
            // The list goes back to the file that stays.
            guard let path = editor?.edit.path else { return }
            if selection != [path] { selection = [path] }
            anchor = path
        case .discard:
            editor = nil
            leaving.go()
        case .save:
            Task { @MainActor [weak self] in
                // A save that failed says so over the text, which stays.
                guard let self, await saveNow() else { self?.answerStays(); return }
                editor = nil
                leaving.go()
            }
        }
    }

    private func answerStays() {
        guard let path = editor?.edit.path, selection != [path] else { return }
        selection = [path]
        anchor = path
    }

    /// Nothing is selected, or the list shows another folder: the preview empties, except for unsaved edits.
    func clearPreview() {
        guard editor?.edit.dirty != true else { return }
        editor = nil
        preview = nil
    }

    /// The listings were read again: the edited file may be another version, or gone.
    func checkEdit() {
        guard let edit = editor?.edit, edit.notice != .changed, let revision = edit.revision,
              let parent = FilesPath.parent(edit.path),
              let listing = listings[FilesPath.normalized(parent)]?.listing ?? listings[parent]?.listing else { return }
        if let entry = listing.entries.first(where: { $0.name == edit.name }) {
            // A symlink's row describes the link; the save checks its target.
            guard entry.kind == .file, FilePreviewLoader.differs(entry, from: revision) else { return }
        } else if listing.truncated || edit.name.hasPrefix(".") || edit.notice == .removed {
            return
        }
        Task { @MainActor in await edit.check() }
    }

    /// The file with unsaved edits, for the questions a close asks.
    var unsavedEdit: String? { editor.flatMap { $0.edit.dirty ? $0.edit.name : nil } }

    // MARK: New File

    /// New File in `folder`: a row at its top takes the name.
    func beginNewFile(in folder: String) {
        guard let source, !source.readOnly else { return }
        leaveEdit { [weak self] in
            guard let self else { return }
            if folder != pinnedRoot, listings[folder] == nil || !expanded.contains(folder) { expanded.insert(folder) }
            if !filter.isEmpty { filter = "" }
            newFile = NewFileDraft(folder: folder)
        }
    }

    func cancelNewFile() {
        if newFile?.creating != true { newFile = nil }
    }

    /// Return on the name: the empty file is made, then opens in the editor.
    func createFile(_ name: String) {
        guard let draft = newFile, !draft.creating else { return }
        if let problem = FileNaming.problem(name) {
            newFile?.problem = problem
            return
        }
        guard let source = source else { return }
        newFile?.creating = true
        newFile?.problem = nil
        let path = FilesPath.join(draft.folder, name)
        Task { @MainActor [weak self] in
            let failure: (any Error)?
            do { _ = try await source.save(path, data: Data(), expected: nil); failure = nil } catch { failure = error }
            guard let self, newFile?.folder == draft.folder else { return }
            if let failure {
                newFile = NewFileDraft(folder: draft.folder, problem: FileEdit.message(failure, name: name))
                return
            }
            newFile = nil
            selection = [path]
            anchor = path
            showPreview(path, entry: nil)
            if splitNarrow { narrowDetail = true }
            openEditor(path)
            TerminalRuntime.shared.files.refresh(id)
        }
    }
}

extension FilesCoordinator {
    /// The files with unsaved edits in tabs `ids`, by name.
    func unsavedEdits(in ids: [UUID]) -> [String] { ids.compactMap { existing($0)?.unsavedEdit } }
}
