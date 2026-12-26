import Foundation
import Observation

/// Reads a file and saves an edited one on a host: what `FileEdit` needs of the Mac's and the phone's files sources.
public protocol FileEditSource: GitSource {
    /// `path` with `data` as its contents, only while it is still `expected` (`.changed` otherwise, `.notFound` once it is
    /// gone); without `expected` a new file (`.exists` where something is). Its mode, owner and links stay.
    func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision
}

public extension FileEditSource {
    func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
        throw FilesSourceError.unsupported("Files cannot be saved here.")
    }
}

/// One file being edited: the version its text came from, whether there is something to save, and what happened to the
/// file meanwhile. The text itself is the text view's (`current`); this never writes but in `save`, and `save` never
/// replaces a version nobody was asked about.
@MainActor @Observable public final class FileEdit {
    public enum Notice: Equatable, Sendable {
        /// The file is another version than the one edited, and there are unsaved edits: `reload` or `keepMine`.
        case changed
        /// The file is gone: `keepMine`, then saving makes it again.
        case removed
        /// The last save did not happen.
        case failed(String)
    }

    /// Larger files are not edited, as they are not previewed.
    public nonisolated static let limit: UInt64 = 2 * 1_048_576

    public nonisolated static let tooLarge = "Files over 2 MB cannot be edited here."
    /// A longer line, in bytes, stalls the text views' layout on every key.
    public nonisolated static let lineLimit = 100_000

    public let path: String
    public var name: String { FilesPath.name(path) }
    public private(set) var format: FileTextFormat
    /// The version on disk the text belongs to; nil once saving is to make the file again.
    public private(set) var revision: FileRevision?
    /// What the text view shows from the start, and again each time `generation` moves on.
    @ObservationIgnored public private(set) var loaded: String
    public private(set) var generation = 0
    public private(set) var dirty = false
    public private(set) var saving = false
    public private(set) var notice: Notice?
    /// The text view's text now.
    @ObservationIgnored public var current: () -> String

    @ObservationIgnored private let source: @MainActor () -> (any FileEditSource)?
    /// The text on disk at `revision`, which edits are compared with.
    @ObservationIgnored private var original: NSString
    /// Keep Mine: there is something to save though the text is what was read.
    @ObservationIgnored private var kept = false
    /// The version `notice` is about, which Keep Mine is ready to replace.
    @ObservationIgnored private var seen: FileRevision?
    @ObservationIgnored private var checking = false

    private init(path: String, text: String, format: FileTextFormat, revision: FileRevision?,
                 source: @escaping @MainActor () -> (any FileEditSource)?) {
        self.path = path
        self.format = format
        self.revision = revision
        self.source = source
        loaded = text
        original = text as NSString
        current = { text }
    }

    /// Reads `path` to edit it: all of it, as text that can be written back byte for byte.
    public static func open(_ path: String, source: @escaping @MainActor () -> (any FileEditSource)?) async throws -> FileEdit {
        guard let from = source() else { throw FilesSourceError.offline("The host") }
        let file = try await read(path, from: from)
        return FileEdit(path: path, text: file.text, format: file.format, revision: file.revision, source: source)
    }

    /// Unsaved text kept from an earlier edit of `path` at `edited`, over the file as it is now: another version, or no
    /// file any more, is asked about before anything is replaced.
    public static func restore(_ text: String, format: FileTextFormat, edited: FileRevision?, path: String,
                               source: @escaping @MainActor () -> (any FileEditSource)?) async throws -> FileEdit {
        let edit: FileEdit
        do {
            edit = try await open(path, source: source)
            if edit.revision != edited {
                edit.seen = edit.revision
                edit.notice = .changed
            }
        } catch FilesSourceError.notFound {
            edit = FileEdit(path: path, text: "", format: format, revision: nil, source: source)
            edit.kept = true
            edit.notice = edited == nil ? nil : .removed
        }
        edit.loaded = text
        edit.current = { text }
        edit.edited(text as NSString)
        return edit
    }

    /// The text on disk, as last read or saved.
    public var saved: String { original as String }

    /// The text changed (a key, a paste, undo): is there something to save?
    public func edited(_ text: NSString) {
        let now = kept || text.length != original.length || !text.isEqual(to: original as String)
        if dirty != now { dirty = now }
    }

    /// Save may run: something to save, and no question about the file open.
    public var savable: Bool { dirty && !saving && notice != .changed && notice != .removed }

    /// Writes the text. True once the file holds all of it.
    @discardableResult public func save() async -> Bool {
        guard !saving else { return false }
        guard dirty else { return true }
        guard savable else { return false }
        guard let source = source() else { return fail("The host is not connected.") }
        let text = current()
        guard let data = format.bytes(text) else {
            return fail("\(format.encoding.title) cannot hold a character in this text.")
        }
        guard UInt64(data.count) <= Self.limit else { return fail(Self.tooLarge) }
        saving = true
        defer { saving = false }
        if notice != nil { notice = nil }
        do {
            finish(text, at: try await source.save(path, data: data, expected: revision))
            return !dirty
        } catch {
            return await settle(error, text: text, data: data, source: source)
        }
    }

    /// Looks at the file again: a new version replaces a text nobody changed, and is asked about otherwise.
    public func check() async {
        guard !saving, !checking, let source = source() else { return }
        checking = true
        defer { checking = false }
        let before = revision
        do {
            let now = try await source.read(path, offset: 0, length: 0, revision: nil).revision
            guard now != revision, now != seen || notice != .changed else { return }
            let file = try await Self.bytes(path, from: source)
            guard !saving, revision == before else { return }
            // The same bytes: only its times or mode moved on.
            if before != nil, file.data == format.bytes(original as String) {
                revision = file.revision
                if notice == .changed || notice == .removed { notice = nil }
            } else if !dirty, let read = FileTextFormat.read(file.data) {
                replace(read.text, format: read.format, revision: file.revision)
            } else {
                seen = file.revision
                notice = .changed
            }
        } catch FilesSourceError.notFound {
            guard !saving, revision == before, before != nil else { return }
            if notice != .removed { notice = .removed }
        } catch {
            // Not reached now: the next look, or the save itself, finds out.
        }
    }

    /// Reload: the file as it is now, in place of the edits.
    public func reload() async {
        guard !saving, let source = source() else { return }
        do {
            let file = try await Self.read(path, from: source)
            replace(file.text, format: file.format, revision: file.revision)
        } catch {
            fail((error as? FilesSourceError)?.message ?? error.localizedDescription)
        }
    }

    /// Keep Mine: the next save replaces the version asked about, and only that one.
    public func keepMine() {
        switch notice {
        case .changed: revision = seen
        case .removed: revision = nil
        case .failed, nil: return
        }
        kept = true
        dirty = true
        seen = nil
        notice = nil
    }

    // MARK: Steps

    private func finish(_ text: String, at revision: FileRevision) {
        self.revision = revision
        original = text as NSString
        kept = false
        seen = nil
        if notice != nil { notice = nil }
        // Typed while it was saved: there is more to save.
        edited(current() as NSString)
    }

    private func replace(_ text: String, format: FileTextFormat, revision: FileRevision) {
        self.format = format
        self.revision = revision
        original = text as NSString
        loaded = text
        current = { text }
        kept = false
        seen = nil
        dirty = false
        notice = nil
        generation += 1
    }

    /// A save that failed, or whose answer was lost: the file on disk says which. It may hold the text already (the
    /// write happened after all, or someone made the same edit).
    private func settle(_ error: any Error, text: String, data: Data, source: any FileEditSource) async -> Bool {
        do {
            let disk = try await Self.bytes(path, from: source)
            if disk.data == data {
                finish(text, at: disk.revision)
                return !dirty
            }
            if disk.revision != revision {
                seen = disk.revision
                notice = .changed
                return false
            }
        } catch FilesSourceError.notFound where revision != nil {
            notice = .removed
            return false
        } catch {
            // The save's own failure is the one to show.
        }
        return fail(Self.message(error, name: name))
    }

    @discardableResult private func fail(_ message: String) -> Bool {
        notice = .failed(message)
        return false
    }

    /// The reading errors, said of a write.
    public nonisolated static func message(_ error: any Error, name: String) -> String {
        switch error as? FilesSourceError {
        case .permissionDenied?: "No permission to write \(name)."
        case .changed?: "\(name) is not the file that was opened."
        case .exists?: "\(name) already exists."
        case .notFound?: "The folder is not there any more."
        case let error?: error.message
        case nil: error.localizedDescription
        }
    }

    private static func bytes(_ path: String, from source: any FileEditSource) async throws -> (data: Data, revision: FileRevision) {
        let file = try await source.read(path, offset: 0, length: limit, revision: nil)
        guard file.revision.kind == .file else { throw FilesSourceError.unsupported("\(FilesPath.name(path)) is not a file.") }
        guard file.revision.size <= limit else {
            throw FilesSourceError.limit(tooLarge)
        }
        guard UInt64(file.data.count) == file.revision.size else { throw FilesSourceError.changed(path) }
        return file
    }

    private static func read(_ path: String, from source: any FileEditSource) async throws
        -> (text: String, format: FileTextFormat, revision: FileRevision) {
        let file = try await bytes(path, from: source)
        guard let read = FileTextFormat.read(file.data) else {
            throw FilesSourceError.unsupported("\(FilesPath.name(path)) is not text that can be saved as it was.")
        }
        guard !read.text.utf8.split(separator: 0x0A).contains(where: { $0.count > lineLimit }) else {
            throw FilesSourceError.limit("\(FilesPath.name(path)) has a line too long to edit here.")
        }
        return (read.text, read.format, file.revision)
    }
}
