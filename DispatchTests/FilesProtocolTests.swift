import DispatchCore
import Foundation
import XCTest
@testable import DispatchApp

final class FilesProtocolTests: RecordedCase {
    /// The local helper admits the files part (no permission_denied), and a listing of / answers: no dot-names
    /// unless asked, folders there, entries in byte order. (Which commands exist is the generated vocabulary.)
    func testLocalHelperAdvertisesFilesOperationsAndAdmitsThem() async throws {
        let listing = try await HelperFilesSource(endpoint: .local, home: nil, hostLabel: nil).list("/", hidden: false)
        XCTAssertEqual(listing.path, "/")
        XCTAssertFalse(listing.truncated)
        XCTAssertFalse(listing.entries.contains { $0.name.hasPrefix(".") })
        XCTAssertTrue(listing.entries.contains { $0.kind == .directory })
        XCTAssertEqual(listing.entries.map(\.name), listing.entries.map(\.name).sorted { Array($0.utf8).lexicographicallyPrecedes(Array($1.utf8)) })
    }

    /// The local helper's git part, as the git tabs read it: in a repository made here, its top level and the status
    /// (an untracked file and a staged one); outside a repository, none. (The part has no command that writes, so
    /// there is nothing to refuse.)
    func testLocalHelperRunsReadOnlyGitAndRefusesTheRest() async throws {
        func git(_ args: [String], in folder: URL) throws {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
            process.arguments = ["git", "-C", folder.path, "-c", "user.name=Test", "-c", "user.email=test@example.com",
                                 "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"] + args
            process.standardError = FileHandle.nullDevice
            XCTAssertEqual(try TestSupport.live(process).status, 0, "git \(args)")
        }
        let source = HelperFilesSource(endpoint: .local, home: nil, hostLabel: nil)
        let root = System.temporary.appendingPathComponent("dispatch-git-" + System.uuid().uuidString)
        let repo = root.appendingPathComponent("repo"), outside = root.appendingPathComponent("plain")
        // Made live, cleanup included: git runs live in replay too (TestSupport.live), in these folders and on these
        // files, while the helper's answers come from the recording.
        func write(_ text: String, _ name: String) throws { try Data(text.utf8).write(to: repo.appendingPathComponent(name)) }
        try FileManager.default.createDirectory(at: repo, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: outside, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        try git(["init", "-q"], in: repo)
        try write("one\n", "tracked.txt")
        try git(["add", "tracked.txt"], in: repo)
        try git(["commit", "-q", "-m", "one"], in: repo)
        try write("one\ntwo\n", "tracked.txt")
        try git(["add", "tracked.txt"], in: repo)
        try write("new\n", "untracked.txt")

        // From the repository and from a folder inside it, the same top level: the repository (git names its real
        // path; System.temporary may sit behind a link). Its own repository, not the checkout, which a VM's
        // synchronized copy is not.
        try FileManager.default.createDirectory(at: repo.appendingPathComponent("sub"), withIntermediateDirectories: true)
        var tops: [String] = []
        for folder in [repo, repo.appendingPathComponent("sub")] {
            let found = try await GitQueries.repository(of: folder.path, source: source)
            let top = try XCTUnwrap(found)
            XCTAssertTrue(top.root.hasPrefix("/") && top.root.hasSuffix("/repo"), top.root)
            tops.append(top.root)
        }
        XCTAssertEqual(tops[0], tops[1])
        let status = try await GitQueries(source: source, root: tops[0]).status()
        XCTAssertFalse(status.truncated)
        XCTAssertEqual(Set(status.changes.map { "\($0.area.rawValue) \($0.kind.rawValue) \($0.path)" }),
                       ["staged M tracked.txt", "untracked U untracked.txt"])
        let got = await System.exists(repo.appendingPathComponent(".git/index.lock"))
        XCTAssertFalse(got)

        // System.temporary is outside any repository.
        let none = try await GitQueries.repository(of: outside.path, source: source)
        XCTAssertNil(none)
    }

    /// Copying out and in on the local helper, as the files tab does: a write, a pack and a read of its archive, then
    /// an unpack into a folder that holds a conflicting name. A transfer still open when its client (the app's link)
    /// goes is removed, staging folder and all, before that helper exits.
    func testLocalHelperCopiesFilesOutAndInAndEndsTransfersItsClientLeftOpen() async throws {
        let files = HelperFilesSource(endpoint: .local, home: nil, hostLabel: nil)
        let root = System.temporary.appendingPathComponent("dispatch-files-" + System.uuid().uuidString)
        let source = root.appendingPathComponent("source"), target = root.appendingPathComponent("target")
        try await System.directory(source.appendingPathComponent("folder"))
        try await System.directory(target)
        defer { await AppReplay.retire { try? await System.remove(root) } }
        func identity(_ folder: URL) async throws -> FileIdentity {
            let listing = try await files.list(folder.path, hidden: true)
            return try XCTUnwrap(listing.identity)
        }

        let file = source.appendingPathComponent("folder/alpha.txt"), notes = source.appendingPathComponent("notes.txt")
        let folderIdentity = try await identity(file.deletingLastPathComponent())
        let sourceIdentity = try await identity(source)
        let written = try await files.write(file.path, data: Data("alpha".utf8), mode: nil, replace: false, parent: folderIdentity, replaced: nil)
        XCTAssertEqual(written.size, 5)
        do {
            _ = try await files.write(file.path, data: Data("again".utf8), mode: nil, replace: false, parent: folderIdentity, replaced: nil)
            XCTFail("files.write replaced a file without replace")
        } catch FilesSourceError.exists {}
        _ = try await files.write(notes.path, data: Data("new notes".utf8), mode: 0o600, replace: false, parent: sourceIdentity, replaced: nil)

        let out = System.uuid().uuidString
        let packed = try await files.pack(transfer: out, base: source.path, paths: [source.appendingPathComponent("folder").path, notes.path])
        XCTAssertEqual(packed.kinds, [.directory, .file])
        XCTAssertEqual([packed.entries, packed.files, packed.folders, packed.bytes, packed.skipped], [3, 2, 1, 14, 0])
        let archive = try await files.read(packed.archive, offset: 0, length: packed.size, revision: nil).data
        XCTAssertEqual(UInt64(archive.count), packed.size)
        try await files.dropArchive(transfer: out)

        try await System.write(Data("old notes".utf8), to: target.appendingPathComponent("notes.txt"))
        let copy = System.uuid().uuidString
        let opened = try await files.openUnpack(transfer: copy, target: target.path, policy: .keep, names: ["folder", "notes.txt"], packed: packed,
                                                parent: try await identity(target), replacements: [:], stripExecutable: false)
        XCTAssertEqual(opened.transfer, copy)
        let progress = try await files.writeUnpack(transfer: copy, data: archive)
        XCTAssertEqual(progress, packed.size)
        let unpacked = try await files.closeUnpack(transfer: copy, commit: true)
        XCTAssertEqual([unpacked.entries, unpacked.bytes, unpacked.replaced, unpacked.kept, unpacked.skipped], [3, 14, 0, 1, 0])
        let got2 = try await System.list(target)
        XCTAssertEqual(got2.sorted(), ["folder", "notes 2.txt", "notes.txt"])
        let got3 = try await System.read(target.appendingPathComponent("notes 2.txt"))
        XCTAssertEqual(got3, Data("new notes".utf8))

        let left = System.uuid().uuidString
        let replacements = try await files.list(target.path, hidden: true).entries.filter { ["folder", "notes.txt"].contains($0.name) }
        let staged = try await files.openUnpack(
            transfer: left, target: target.path, policy: .replace, names: ["folder", "notes.txt"], packed: packed, parent: try await identity(target),
            replacements: Dictionary(uniqueKeysWithValues: try replacements.map { ($0.name, try XCTUnwrap($0.identity)) }),
            stripExecutable: false)
        _ = try await files.writeUnpack(transfer: left, data: archive.prefix(100))
        let got4 = await System.exists(URL(fileURLWithPath: staged.staging))
        XCTAssertTrue(got4)
        // The app's link goes (its helper exits once it has ended what that link left open); the next call starts another.
        await AppHelper.shared.stop(rotate: true)
        let got5 = await System.exists(URL(fileURLWithPath: staged.staging))
        XCTAssertFalse(got5, "the disconnected client's staging folder")
        let got6 = try await System.list(target)
        XCTAssertEqual(got6.sorted(), ["folder", "notes 2.txt", "notes.txt"])
    }
}
