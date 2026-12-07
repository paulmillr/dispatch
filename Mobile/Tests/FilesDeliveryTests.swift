import DispatchWire
import Foundation
import XCTest
@testable import DispatchMobile

/// Files' reads and writes that must not go wrong quietly (docs/ios.md, Files): Share takes only the whole revision the
/// preview read, a folder read is the helper's `is_directory` (listed instead), Open in Terminal types only into a
/// terminal whose screen is the server's now and awaits the helper's answer, and folder rows' counts come back after a
/// reconnect.
@MainActor
final class FilesDeliveryTests: RecordedCase {
    /// Files in memory whose reads can come back short, or answer another revision than the one asked for.
    final class Files: MobileFilesSource, @unchecked Sendable {
        var route: UInt64? { nil }
        var hostLabel: String? { nil }
        var files: [String: Data]
        var folders: Set<String>
        /// Reads of a path after this many come back with their last byte missing (a cut stream).
        var shortAfter: [String: Int] = [:]
        /// Reads of a path after this many see the file rewritten (a new revision).
        var changeAfter: [String: Int] = [:]
        /// The source answers whatever revision it finds, ignoring the guard (as a broken one would).
        var ignoresGuard = false
        private(set) var reads: [(path: String, offset: UInt64, length: UInt64)] = []
        private(set) var lists: [String] = []

        init(_ files: [String: Data], folders: Set<String> = []) {
            self.files = files
            self.folders = folders
        }

        func list(_ path: String, hidden: Bool) async throws -> FileListing {
            lists.append(path)
            guard folders.contains(path) else { throw FilesSourceError.notDirectory(path) }
            return FileListing(path: path, entries: [], truncated: false)
        }

        func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
            let length = length ?? UInt64.max
            reads.append((path, offset, length))
            let count = reads.filter { $0.path == path }.count
            if folders.contains(path) { throw FilesSourceError.isDirectory(path) }
            guard let data = files[path] else { throw FilesSourceError.notFound(path) }
            let generation = changeAfter[path].map { count > $0 ? 2 : 1 } ?? 1
            let current = FileRevision(kind: .file, size: UInt64(data.count), device: 1, inode: 7,
                                       modifiedNs: "1800000000000000000", changedNs: String(generation))
            if let revision, revision != current, !ignoresGuard { throw FilesSourceError.changed(path) }
            let start = Int(min(offset, UInt64(data.count))), end = start + Int(min(UInt64(data.count - start), length))
            var window = data.subdata(in: start..<end)
            if let after = shortAfter[path], count > after, !window.isEmpty { window = window.dropLast() }
            return (window, current)
        }

        func git(_ path: String, args: [String], limit: UInt64) async throws -> GitOutput {
            GitOutput(status: 128, output: "", truncated: false)
        }
    }

    /// Real reads with faults at the consumer boundary: truncate only this read's leased cache copy, or rewrite the
    /// fixture file and then deliberately omit its revision guard. Bytes, revisions and failures still come from real
    /// helper/file I/O, recorded for replay; no answer is manufactured for the model.
    final class Faults: MobileFilesSource, @unchecked Sendable {
        let files: FilePreviewTests.Fixture
        var shortAfter: [String: Int] = [:]
        var changeAfter: [String: Int] = [:]
        var ignoresGuard = false
        private(set) var reads: [(path: String, offset: UInt64, length: UInt64)] = []

        @MainActor init(_ contents: [String: Data]) async throws {
            files = try await FilePreviewTests.Fixture(contents)
        }

        var route: UInt64? { files.route }
        var hostLabel: String? { files.hostLabel }

        func list(_ path: String, hidden: Bool) async throws -> FileListing {
            try await files.list(path, hidden: hidden)
        }

        func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
            reads.append((path, offset, length ?? .max))
            let count = reads.filter { $0.path == path }.count
            if let after = changeAfter[path], count == after + 1 {
                let target = files.root + path, data = files.files[path]!
                _ = try await AppReplay.call("test.share.replace", target) {
                    try data.write(to: URL(fileURLWithPath: target), options: .atomic)
                    return AppReplay.Nothing()
                }
            }
            do {
                if let after = shortAfter[path], count > after {
                    return try await short(path, offset: offset, length: length, revision: revision)
                }
                return try await files.read(path, offset: offset, length: length, revision: ignoresGuard ? nil : revision)
            } catch FilesSourceError.changed {
                throw FilesSourceError.changed(path)
            }
        }

        private func short(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
            let route = try XCTUnwrap(route)
            let object = AppHelper.objects.open(route: route) { _, _ in }
            defer { AppHelper.objects.close(object) }
            let guardRevision = revision.map {
                Api.FilesRevision(kind: .file, size: $0.size, device: $0.device, inode: $0.inode,
                                  modifiedNs: Int64($0.modifiedNs)!, changedNs: Int64($0.changedNs)!)
            }
            let params = Api.FilesReadParams(object: object.id, path: Array((files.root + path).utf8), offset: offset,
                                            length: length, revision: guardRevision)
            let read = try await AppHelper.call(Api.Commands.FilesRead.self, params, route: route)
            defer { AppHelper.release(object, Api.Commands.FilesRelease.self, .init(path: read.path, lease: read.lease), route: route) }
            let metadata = try XCTUnwrap(read.revision)
            XCTAssertEqual(metadata.kind, .file)
            let copy = String(decoding: read.path, as: UTF8.self)
            let data = try await AppReplay.call("test.share.short-copy", copy) {
                let file = try FileHandle(forUpdating: URL(fileURLWithPath: copy))
                defer { try? file.close() }
                let original = try file.readToEnd() ?? Data()
                // A cache entry can have other leases. Restore its actual bytes in place before our lease ends,
                // including on a failed read, so this fault cannot corrupt a later consumer's cached revision.
                defer {
                    do {
                        try file.seek(toOffset: 0)
                        try file.truncate(atOffset: 0)
                        try file.write(contentsOf: original)
                    } catch { AppReplay.fail(error) }
                }
                if !original.isEmpty { try file.truncate(atOffset: UInt64(original.count - 1)) }
                return try Data(contentsOf: URL(fileURLWithPath: copy))
            }
            return (data, FileRevision(kind: .file, size: metadata.size, device: metadata.device, inode: metadata.inode,
                                       modifiedNs: String(metadata.modifiedNs), changedNs: String(metadata.changedNs)))
        }
    }

    private func preview(_ path: String, _ files: (any MobileFilesSource)?) -> FilePreview {
        FilePreview(path: path, host: "mba2") { files }
    }

    private func refused(_ preview: FilePreview, limit: UInt64 = FilePreview.shareLimit) async -> FilesSourceError? {
        do {
            let data = try await preview.bytes(limit: limit)
            XCTFail("Shared \(data.count) bytes")
            return nil
        } catch {
            return error as? FilesSourceError
        }
    }

    // MARK: Share (item 10)

    /// A file one byte past the limit is refused before anything is read for it: its first bytes are never shared.
    func testShareRefusesAFileJustOverTheLimit() async throws {
        let files = try await FilePreviewTests.Fixture(["/w/app.bin": Data([0] + Array(repeating: 1, count: 1_024))])
        let binary = preview("/w/app.bin", files)
        await binary.load()
        XCTAssertEqual(binary.content, .binary)
        XCTAssertTrue(binary.canShare)
        let reads = files.reads.count
        guard case .limit? = await refused(binary, limit: 1_024) else { return XCTFail("not refused for its size") }
        XCTAssertEqual(files.reads.count, reads, "Nothing read past the head")
        let whole = try await binary.bytes(limit: 1_025)
        XCTAssertEqual(whole.count, 1_025, "At the limit it is shared whole")
    }

    /// Share and Save to Photos copy a file larger than one read to the phone in `chunk` reads of the revision shown,
    /// byte for byte; a file rewritten midway fails and leaves no copy behind. A video is one by its name.
    func testDownloadCopiesALargeFileInChunksOfOneRevision() async throws {
        let size = Int(FilePreview.chunk) * 2 + 5
        let video = Data((0..<size).map { UInt8($0 % 251) })
        let files = Files(["/w/clip.MP4": video])
        let clip = preview("/w/clip.MP4", files)
        await clip.load()
        XCTAssertTrue(clip.canShare)
        XCTAssertTrue(clip.isVideo)
        XCTAssertFalse(preview("/w/clip.mp4.txt", files).isVideo)
        let before = files.reads.count
        let item = try await clip.download()
        defer { item.remove() }
        XCTAssertEqual(item.url.lastPathComponent, "clip.MP4")
        XCTAssertEqual(try Data(contentsOf: item.url), video)
        XCTAssertEqual(files.reads.dropFirst(before).map(\.length), [FilePreview.chunk, FilePreview.chunk, 5])

        let changing = Files(["/w/big.mov": video])
        let moved = preview("/w/big.mov", changing)
        await moved.load()
        changing.changeAfter["/w/big.mov"] = changing.reads.count + 1
        do {
            let copy = try await moved.download()
            copy.remove()
            XCTFail("A file changed midway was copied")
        } catch FilesSourceError.changed {}
        let left = (try? FileManager.default.contentsOfDirectory(at: FilesShareItem.folder, includingPropertiesForKeys: nil)) ?? []
        XCTAssertFalse(try left.contains { try FileManager.default.contentsOfDirectory(atPath: $0.path).contains("big.mov") },
                       "A failed copy is removed")
        do {
            let copy = try await clip.download(limit: UInt64(size - 1))
            copy.remove()
            XCTFail("A file past the limit was copied")
        } catch FilesSourceError.limit {}
    }

    /// A preview that failed or loaded offline has no revision: Share is off, and asking anyway reads nothing, even once
    /// the host is back; loading again (Try again) brings it.
    func testFailedAndOfflinePreviewsShareNothingAfterAReconnect() async throws {
        var online = false
        let files = try await FilePreviewTests.Fixture(["/w/app.bin": Data([0, 1, 2, 3])])
        let offline = FilePreview(path: "/w/app.bin", host: "mba2") { online ? files : nil }
        await offline.load()
        XCTAssertEqual(offline.content, .failed("mba2 is offline."))
        XCTAssertFalse(offline.canShare)
        online = true
        guard case .other(code: "not_loaded", _)? = await refused(offline) else { return XCTFail("shared without a revision") }
        XCTAssertTrue(files.reads.isEmpty, "No read of a size nobody gave")
        await offline.load()
        XCTAssertTrue(offline.canShare)
        let bytes = try await offline.bytes()
        XCTAssertEqual(bytes, Data([0, 1, 2, 3]))

        let missing = preview("/w/later.bin", files)
        await missing.load()
        XCTAssertEqual(missing.content, .failed("later.bin is not on mba2 any more."))
        let path = files.root + "/w/later.bin"
        _ = try await AppReplay.call("test.share.file-arrives", path) {
            try Data([9, 9]).write(to: URL(fileURLWithPath: path))
            return AppReplay.Nothing()
        }
        XCTAssertFalse(missing.canShare)
        let before = files.reads.count
        guard case .other? = await refused(missing) else { return XCTFail("a failed preview shared") }
        XCTAssertEqual(files.reads.count, before)
    }

    /// The read Share makes must be the revision's whole length: a short one fails closed.
    func testShareFailsClosedOnAShortRead() async throws {
        let files = try await Faults(["/w/app.bin": Data([0] + Array(repeating: 7, count: 99))])
        files.shortAfter["/w/app.bin"] = 1
        let binary = preview("/w/app.bin", files)
        await binary.load()
        XCTAssertEqual(binary.content, .binary)
        let short = await refused(binary)
        XCTAssertEqual(short, .changed("/w/app.bin"))
        XCTAssertEqual(files.reads.last?.length, 100, "Asked for the revision's size")
    }

    /// The file rewritten between the preview's read and Share's: refused, whether the source honours the revision guard
    /// (`changed`) or answers the new revision anyway.
    func testShareFailsClosedWhenTheRevisionChanges() async throws {
        let files = try await Faults(["/w/app.bin": Data([0, 1, 2, 3])])
        files.changeAfter["/w/app.bin"] = 1
        let binary = preview("/w/app.bin", files)
        await binary.load()
        let guarded = await refused(binary)
        XCTAssertEqual(guarded, .changed("/w/app.bin"))
        files.ignoresGuard = true
        let unguarded = await refused(binary)
        XCTAssertEqual(unguarded, .changed("/w/app.bin"), "Another revision's bytes are not this file's")
    }

    /// A whole text shares what loaded, without a read; a truncated one is read whole at its revision.
    func testShareOfTextIsTheWholeRevision() async throws {
        let small = Data("let a = 1\n".utf8)
        let long = Data(String(repeating: String(repeating: "z", count: 99) + "\n", count: 3_000).utf8)
        let files = try await FilePreviewTests.Fixture(["/w/a.ts": small, "/w/big.log": long])
        let text = FilePreview(path: "/w/a.ts", host: "mba2") { files }
        await text.load()
        let reads = files.reads.count
        let bytes = try await text.bytes()
        XCTAssertEqual(bytes, small)
        XCTAssertEqual(files.reads.count, reads)
        let head = FilePreview(path: "/w/big.log", host: "mba2") { files }
        await head.load()
        XCTAssertTrue(head.truncated)
        let whole = try await head.bytes()
        XCTAssertEqual(whole, long)
        XCTAssertEqual(files.reads.last?.length, UInt64(long.count))
    }

    // MARK: Folders (item 13)

    private final class CountLink {
        var source: (any MobileFilesSource)?
        func connect(_ source: (any MobileFilesSource)?) { self.source = source }
    }

    private func browser(_ link: CountLink) -> FilesBrowser {
        FilesBrowser(tab: FilesListingTests.ref, host: "mba2", pause: { _ in }) { link.source }
    }

    private func listed(_ files: FilePreviewTests.Fixture, _ path: String) -> Int {
        AppHelper.asked.withLock { $0 }.filter {
            guard $0.route == files.route, case .files(.open(let request)) = $0.command else { return false }
            return request.path == Array((files.root + path).utf8)
        }.count
    }

    /// Rows requested before the source is available are listed through the actual helper when it comes back.
    func testCountsAskedOfflineComeWithTheConnection() async throws {
        let link = CountLink(), browser = browser(link)
        for name in ["a", "b", "c"] { browser.needCount("/w/\(name)") }
        XCTAssertEqual(browser.countsPending, 3, "Waiting, not dropped")
        let helper = try await TestSupport.fixtureFileCounts(["/w/a", "/w/b", "/w/c"])
        link.connect(helper)
        await browser.reconnected()
        try await TestSupport.eventually { ["a", "b", "c"].allSatisfy { browser.count("/w/\($0)")?.count == 2 } }
        XCTAssertEqual(["a", "b", "c"].map { listed(helper, "/w/\($0)") }, [1, 1, 1])
    }

    func testRowsOffScreenAreNotCountedAfterAReconnect() async throws {
        let link = CountLink(), browser = browser(link)
        browser.needCount("/w/kept")
        browser.needCount("/w/gone")
        browser.dropCount("/w/gone")
        let helper = try await TestSupport.fixtureFileCounts(["/w/kept", "/w/gone", "/w/later"])
        link.connect(helper)
        await browser.reconnected()
        try await TestSupport.eventually { browser.count("/w/kept") != nil }
        XCTAssertEqual(listed(helper, "/w/gone"), 0)
        link.connect(nil)
        browser.needCount("/w/later")
        browser.cancelCounts()
        link.connect(helper)
        await browser.reconnected()
        XCTAssertEqual(browser.countsPending, 0, "Nothing queued or running for it")
    }

    func testEveryRowOnScreenIsCountedAfterAReconnect() async throws {
        let link = CountLink(), browser = browser(link)
        let rows = (0..<(FilesBrowser.countQueueLimit + 8)).map { "/w/r\($0)" }
        for row in rows { browser.needCount(row) }
        XCTAssertEqual(browser.countsPending, FilesBrowser.countQueueLimit, "The queue keeps its bound")
        let more = (0..<(FilesBrowser.countQueueLimit + 8)).map { "/w/m\($0)" }
        let helper = try await TestSupport.fixtureFileCounts(rows + more)
        link.connect(helper)
        await browser.reconnected()
        try await TestSupport.eventually { rows.allSatisfy { browser.count($0) != nil } }
        XCTAssertEqual(rows.map { listed(helper, $0) }, Array(repeating: 1, count: rows.count))
        let order = AppHelper.asked.withLock { $0 }.compactMap { request -> String? in
            guard request.route == helper.route, case .files(.open(let params)) = request.command else { return nil }
            let path = String(decoding: params.path, as: UTF8.self)
            guard path.hasPrefix(helper.root) else { return nil }
            return String(path.dropFirst(helper.root.count))
        }
        XCTAssertEqual(Set(order.prefix(4)), Set(rows.prefix(4)), "The rows' order")

        for row in more { browser.needCount(row) }
        try await TestSupport.eventually { more.allSatisfy { browser.count($0) != nil } }
        XCTAssertEqual(more.map { listed(helper, $0) }, Array(repeating: 1, count: more.count))
    }

    /// The helper's `is_directory` is the folder's own error on both sides; a folder read shows its listing without
    /// another request, and a genuine refusal (`invalid_request`, a socket) stays an error, never a folder.
    func testAFolderReadIsTheHelpersIsDirectory() async throws {
        XCTAssertEqual(FilesSourceError(HelperFailure(code: "is_directory", message: "is a directory"), path: "/w/src", host: "mba2"),
                       .isDirectory("/w/src"))
        XCTAssertEqual(FilesSourceError(HelperFailure(code: "invalid_request", message: "x"), path: "/w/s", host: "mba2"),
                       .other(code: "invalid_request", message: "x"))
        let files = Files([:], folders: ["/w/src"])
        let folder = preview("/w/src", files)
        await folder.load()
        XCTAssertEqual(folder.content, .folder)
        XCTAssertTrue(files.lists.isEmpty, "The helper said so: nothing to probe")
        XCTAssertFalse(folder.canShare)

        final class Socket: MobileFilesSource, @unchecked Sendable {
            var route: UInt64? { nil }
            var hostLabel: String? { nil }
            func list(_ path: String, hidden: Bool) async throws -> FileListing { FileListing(path: path, entries: [], truncated: false) }
            func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
                throw FilesSourceError(HelperFailure(code: "invalid_request", message: "invalid input parameter"), path: path, host: "mba2")
            }
            func git(_ path: String, args: [String], limit: UInt64) async throws -> GitOutput { GitOutput(status: 0, output: "", truncated: false) }
        }
        let socket = Socket()
        let refused = FilePreview(path: "/w/s.sock", host: "mba2") { socket }
        await refused.load()
        XCTAssertEqual(refused.content, .failed("invalid input parameter"), "Not shown as a folder")

        do {
            _ = try await FilesSample.shared.read("/Users/sam/src/web/src", offset: 0, length: 16, revision: nil)
            XCTFail("The sample read a folder")
        } catch let error as FilesSourceError {
            XCTAssertEqual(error, .isDirectory("/Users/sam/src/web/src"))
        }
    }

}

extension TestSupport {
    fileprivate static func fixtureFileCounts(_ rows: [String]) async throws -> FilePreviewTests.Fixture {
        var files: [String: Data] = [:]
        for row in rows { for name in ["a", "b"] { files[row + "/" + name] = Data() } }
        return try await FilePreviewTests.Fixture(files)
    }
}

extension FilesDeliveryTests {
    /// Holds delivery of a genuine helper listing at the consumer boundary. Closing the old source cancels those
    /// reads; a reconnect must ask the new source instead of accepting any of the old replies.
    private final class CountReadGate: MobileFilesSource, @unchecked Sendable {
        let source: FilePreviewTests.Fixture
        private let lock = NSLock()
        private var closed = false
        private var waiting: [CheckedContinuation<Void, any Error>] = []
        init(_ source: FilePreviewTests.Fixture) { self.source = source }
        var route: UInt64? { source.route }
        var hostLabel: String? { source.hostLabel }
        var pending: Int { lock.withLock { waiting.count } }
        func list(_ path: String, hidden: Bool) async throws -> FileListing {
            let listing = try await source.list(path, hidden: hidden)
            try await withCheckedThrowingContinuation { continuation in
                let stopped = lock.withLock {
                    if closed { return true }
                    waiting.append(continuation)
                    return false
                }
                if stopped { continuation.resume(throwing: CancellationError()) }
            }
            return listing
        }
        func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
            try await source.read(path, offset: offset, length: length, revision: revision)
        }
        func close() {
            let replies = lock.withLock {
                closed = true
                defer { waiting.removeAll() }
                return waiting
            }
            for reply in replies { reply.resume(throwing: CancellationError()) }
        }
    }

    func testADropDuringCountsAsksThemAgainAfterTheReconnect() async throws {
        let link = CountLink(), browser = browser(link)
        let rows = (0..<6).map { "/w/d\($0)" }
        let first = CountReadGate(try await TestSupport.fixtureFileCounts(rows))
        defer { first.close() }
        link.connect(first)
        for row in rows { browser.needCount(row) }
        try await TestSupport.eventually { first.pending == FilesBrowser.countConcurrency }
        link.connect(nil)
        first.close()
        try await TestSupport.eventually { browser.countsPending == rows.count - FilesBrowser.countConcurrency }
        XCTAssertTrue(rows.allSatisfy { browser.count($0) == nil })
        let second = try await TestSupport.fixtureFileCounts(rows)
        link.connect(second)
        await browser.reconnected()
        try await TestSupport.eventually { rows.allSatisfy { browser.count($0)?.count == 2 } }
        XCTAssertEqual(rows.map { listed(second, $0) }, Array(repeating: 1, count: rows.count))
    }

    func testRapidReconnectsAskEachRowOnce() async throws {
        let link = CountLink(), browser = browser(link)
        let old = CountReadGate(try await TestSupport.fixtureFileCounts(["/w/running", "/w/queued"]))
        defer { old.close() }
        link.connect(old)
        browser.needCount("/w/running")
        try await TestSupport.eventually { old.pending == 1 }
        link.connect(nil)
        browser.needCount("/w/queued")
        let helper = try await TestSupport.fixtureFileCounts(["/w/running", "/w/queued"])
        link.connect(helper)
        async let one: Void = browser.reconnected()
        async let two: Void = browser.reconnected()
        _ = await (one, two)
        await browser.reconnected()
        try await TestSupport.eventually { browser.count("/w/queued") != nil }
        XCTAssertEqual(listed(helper, "/w/queued"), 1)
        XCTAssertEqual(listed(helper, "/w/running"), 0, "Still running on the old connection")
        old.close()
        try await TestSupport.eventually { browser.count("/w/running") != nil }
        XCTAssertEqual(listed(helper, "/w/running"), 1)
        XCTAssertEqual(listed(helper, "/w/queued"), 1)
    }
}
