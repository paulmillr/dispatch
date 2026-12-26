import DispatchCore
import CryptoKit
import DispatchLink
import DispatchWire
import Foundation
import os

/// HelperFilesSource's calls on the new helper's files part, each one command and its result in the files views'
/// models: a listing is files.open's first value (the app still asks again: to delete with its loop, the open kept then
/// re-lists); a read fills the helper's cache with the window asked for, whose bytes come from that copy, released once
/// read. Paths cross as their UTF-8 bytes.
enum FilesLink {
  /// The bytes of an image pty view `view` shows (PtyState.images: its hash and size), read as a file is (files.read's
  /// blob source, the helper's leased copy, the recorded read) and checked against its hash. The app's own result says
  /// no size (only a parent helper's does): the copy's length is checked instead.
  static func image(_ route: UInt64, view: AppHelper.Objects.Key, hash: Data, size: UInt32) async throws -> Data {
    guard view.route == route, hash.count == 32, size <= 64 * 1024 * 1024 else { throw LinkError.malformed }
    let object = AppHelper.objects.open(route: route) { _, _ in }
    defer { AppHelper.objects.close(object) }
    guard object.epoch == view.epoch else { throw LinkError.lost }
    let params = Api.FilesReadParams(object: object.id, path: [], offset: 0, length: UInt64(size), revision: nil,
                                     blob: Api.FilesBlobSource(view: view.id, hash: Array(hash)))
    let read = try await AppHelper.call(Api.Commands.FilesRead.self, params, route: route, epoch: view.epoch)
    defer { AppHelper.release(object, Api.Commands.FilesRelease.self, .init(path: read.path, lease: read.lease), route: route) }
    let copy = String(decoding: read.path, as: UTF8.self)
    let data = try await AppReplay.call("file.read", copy) { try Data(contentsOf: URL(fileURLWithPath: copy)) }
    guard data.count == Int(size), Data(SHA256.hash(data: data)) == hash else { throw LinkError.malformed }
    return data
  }

  static func list(_ route: UInt64, path: String, hidden: Bool) async throws -> FileListing {
    let (values, more) = AsyncStream<Api.FilesListingUpdate?>.makeStream()
    let object = AppHelper.objects.open(route: route) { _, value in
      if case .files(.listing(let update))? = value { more.yield(update) } else if value == nil { more.yield(nil) }
    }
    defer { AppHelper.release(object, Api.Commands.FilesClose.self, .init(object: object.id), route: route) }
    try await call(Api.Commands.FilesOpen.self, .init(object: object.id, path: Array(path.utf8), deep: false), route: route)
    for await update in values {
      guard let update else { throw LinkError.lost }
      guard update.below.isEmpty else { continue }
      return try listing(update, path: path, hidden: hidden)
    }
    throw LinkError.lost
  }

  /// A folder's listing as the files views take it. A listing cut to nothing is one the helper could not send at all
  /// (larger than its link carries; a cut it makes itself keeps what fits): `HelperFailure.tooLarge`, not an empty folder.
  static func listing(_ update: Api.FilesListingUpdate, path: String, hidden: Bool) throws -> FileListing {
    if update.truncated && update.listing.entries.isEmpty { throw HelperFailure.tooLarge }
    // A name is one path component: none with a slash or NUL, none that is "." or "..", none past `nameLimit` bytes
    // (what a host's helper says is not checked there for us). Such an entry is left out.
    let entries = update.listing.entries.filter(Self.named).map { entry in
      FileEntry(name: String(decoding: entry.name, as: UTF8.self), kind: kind(entry.kind), size: entry.size,
                modified: Date(timeIntervalSince1970: Double(entry.modified) / 1e9), targetKind: entry.target.map(kind),
                identity: entry.identity.map(identity))
    }
    return FileListing(path: path, entries: hidden ? entries : entries.filter { !$0.isHidden }, truncated: update.truncated,
                       identity: update.listing.identity.map(identity))
  }

  /// The longest name a directory entry has, bytes, as the helper reads them: macOS's `struct dirent` holds 1,024 (an APFS
  /// name of 255 UTF-16 units takes up to 765 bytes of UTF-8), Linux 255.
  static let nameLimit = 1_024

  /// Whether a listing's entry names one file in its folder.
  static func named(_ entry: Api.FilesEntry) -> Bool {
    !entry.name.isEmpty && entry.name.count <= nameLimit && !entry.name.contains(0x2F) && !entry.name.contains(0)
      && entry.name != Array(".".utf8) && entry.name != Array("..".utf8)
  }

  /// `length` bytes from `offset` (nil: to the end), refused if the file is no longer `revision`; the whole file's revision.
  static func read(_ route: UInt64, path: String, offset: UInt64, length: UInt64?, revision: FileRevision? = nil) async throws
    -> (data: Data, revision: FileRevision) {
    let object = AppHelper.objects.open(route: route) { _, _ in }
    defer { AppHelper.objects.close(object) }
    let params = Api.FilesReadParams(object: object.id, path: Array(path.utf8), offset: offset, length: length, revision: revision.map(Self.revision))
    let read = try await call(Api.Commands.FilesRead.self, params, route: route)
    defer { AppHelper.release(object, Api.Commands.FilesRelease.self, .init(path: read.path, lease: read.lease), route: route) }
    guard let source = read.revision else { throw HelperFailure(code: "unsupported", message: "The helper did not say which revision it read.") }
    // The copy is the helper's file, outside the app: its bytes are the app's I/O (replay answers the recorded ones).
    let copy = String(decoding: read.path, as: UTF8.self)
    return (try await AppReplay.call("file.read", copy) {
      if let length {
        let attributes = try FileManager.default.attributesOfItem(atPath: copy)
        guard let size = (attributes[.size] as? NSNumber)?.uint64Value, size <= length else {
          throw HelperFailure.tooLarge
        }
      }
      return try Data(contentsOf: URL(fileURLWithPath: copy))
    }, Self.revision(source))
  }

  /// A whole UTF-8 text file up to `limit` bytes on `route` (reads `limit + 1` bytes so files past the limit are told
  /// apart from ones at it); binary (NUL), non-UTF-8 or larger files throw `HelperFailure(code: "unsupported")`.
  static func text(_ route: UInt64, path: String, limit: UInt64 = 2 << 20) async throws -> String {
    let result = try await read(route, path: path, offset: 0, length: limit + 1)
    guard UInt64(result.data.count) <= limit, !result.data.contains(0),
          let text = String(data: result.data, encoding: .utf8) else {
      throw HelperFailure(code: "unsupported", message: "Only UTF-8 text files up to 2 MB can be shown.")
    }
    return text
  }

  static func summary(_ route: UInt64, path: String) async throws -> FolderSummary {
    let s = try await call(Api.Commands.FilesSummary.self, .init(path: Array(path.utf8), limit: 0), route: route)
    return FolderSummary(files: s.files, folders: s.folders, bytes: s.bytes, truncated: s.truncated)
  }

  static func write(_ route: UInt64, path: String, data: Data, mode: UInt32?, replace: Bool, parent: FileIdentity,
                    replaced: FileIdentity?) async throws -> FileRevision {
    let params = Api.FilesWriteParams(path: Array(path.utf8), bytes: Array(data), mode: mode, replace: replace, parent: identity(parent),
                                      replaced: replaced.map(identity))
    return revision(try await call(Api.Commands.FilesWrite.self, params, route: route))
  }

  /// An edited file (`FileEditSource.save`).
  static func save(_ route: UInt64, path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
    let params = Api.FilesSaveParams(path: Array(path.utf8), bytes: Array(data), expected: expected.map(revision))
    return revision(try await call(Api.Commands.FilesSave.self, params, route: route))
  }

  static func pack(_ route: UInt64, transfer: String, base: String, paths: [String]) async throws -> PackedArchive {
    let params = Api.FilesPackParams(transfer: transfer, base: Array(base.utf8), paths: paths.map { Array($0.utf8) }, limit: 0)
    let p = try await call(Api.Commands.FilesPack.self, params, route: route)
    return PackedArchive(archive: String(decoding: p.archive, as: UTF8.self), entries: p.entries, files: p.files, folders: p.folders,
                         bytes: p.bytes, size: p.size, skipped: p.skipped, kinds: p.kinds.map(kind))
  }

  static func drop(_ route: UInt64, transfer: String) async throws {
    try await call(Api.Commands.FilesPackDrop.self, .init(transfer: transfer), route: route)
  }

  static func unpack(_ route: UInt64, transfer: String, target: String, policy: ConflictPolicy, names: [String], packed: PackedArchive, parent: FileIdentity,
                     replacements: [String: FileIdentity], stripExecutable: Bool) async throws -> UnpackTransfer {
    let policy: Api.FilesPolicy = switch policy { case .replace: .replace; case .keep: .keep; case .skip: .skip }
    let params = Api.FilesUnpackOpenParams(
      transfer: transfer, target: Array(target.utf8), policy: policy, names: names.map { Array($0.utf8) }, parent: identity(parent),
      replacements: replacements.map { .init(name: Array($0.key.utf8), device: $0.value.device, inode: $0.value.inode) },
      entries: packed.entries, bytes: packed.bytes,
      kinds: packed.kinds.map { kind in kinds.first { $0.1 == kind }?.0 ?? .other }, stripExecutable: stripExecutable)
    let t = try await call(Api.Commands.FilesUnpackOpen.self, params, route: route)
    return UnpackTransfer(transfer: t.transfer, staging: String(decoding: t.staging, as: UTF8.self))
  }

  /// The bytes staged so far.
  static func append(_ route: UInt64, transfer: String, data: Data) async throws -> UInt64 {
    try await call(Api.Commands.FilesUnpackWrite.self, .init(transfer: transfer, bytes: Array(data)), route: route).bytes
  }

  static func close(_ route: UInt64, transfer: String, commit: Bool) async throws -> UnpackResult {
    let u = try await call(Api.Commands.FilesUnpackClose.self, .init(transfer: transfer, commit: commit), route: route)
    return UnpackResult(entries: u.entries, bytes: u.bytes, replaced: u.replaced, kept: u.kept, skipped: u.skipped)
  }

  /// A folder and the parents it lacks; one that is there stays.
  static func mkdir(_ route: UInt64, path: String) async throws {
    try await call(Api.Commands.FilesMkdir.self, .init(path: Array(path.utf8)), route: route)
  }

  /// `from` to `to`, where nothing may be: a rename, or to another volume a copy and then the original removed.
  static func move(_ route: UInt64, from: String, to: String) async throws {
    try await call(Api.Commands.FilesMove.self, .init(from: Array(from.utf8), to: Array(to.utf8)), route: route)
  }

  /// A file, or a folder with everything in it.
  static func remove(_ route: UInt64, path: String) async throws {
    try await call(Api.Commands.FilesRemove.self, .init(path: Array(path.utf8)), route: route)
  }

  /// One files command; its errors carry the filesystem plugin's codes (AppHelper.call), which the files views map again.
  @discardableResult
  private static func call<C: Api.Call>(_ command: C.Type, _ params: C.Params, route: UInt64) async throws -> C.Result {
    try await AppHelper.call(command, params, route: route)
  }

  private static let kinds: [(Api.FilesKind, FileEntryKind)] = [(.file, .file), (.directory, .directory), (.symlink, .symlink), (.other, .other)]
  private static func kind(_ k: Api.FilesKind) -> FileEntryKind { kinds.first { $0.0 == k }?.1 ?? .other }
  private static func identity(_ i: Api.FilesIdentity) -> FileIdentity { FileIdentity(device: i.device, inode: i.inode) }
  private static func identity(_ i: FileIdentity) -> Api.FilesIdentity { Api.FilesIdentity(device: i.device, inode: i.inode) }

  /// The nanosecond stamps as the files views keep them (decimal strings).
  private static func revision(_ r: Api.FilesRevision) -> FileRevision {
    FileRevision(kind: kind(r.kind), size: r.size, device: r.device, inode: r.inode, modifiedNs: String(r.modifiedNs), changedNs: String(r.changedNs))
  }

  private static func revision(_ r: FileRevision) -> Api.FilesRevision {
    Api.FilesRevision(kind: kinds.first { $0.1 == r.kind }?.0 ?? .other, size: r.size, device: r.device, inode: r.inode,
                      modifiedNs: Int64(r.modifiedNs) ?? 0, changedNs: Int64(r.changedNs) ?? 0)
  }
}

/// The images one pty view shows, read by hash (`FilesLink.image`) at most 64 MiB of them, kept while the view's state
/// still shows them: its text and state never wait for them. A read for another view or route starts over, so a late
/// answer never fills another view's images.
actor PtyImageBlobs {
  private var view: AppHelper.Objects.Key?
  private var route: UInt64?
  private var bytes: [Data: Data] = [:]

  func clear(view: AppHelper.Objects.Key) {
    guard self.view == view else { return }
    (self.view, route, bytes) = (nil, nil, [:])
  }

  func read(_ images: [Api.PtyImage], route: UInt64, view: AppHelper.Objects.Key,
            loaded: @Sendable ([Data: Data]) -> Void) async throws {
    try Task.checkCancellation()
    if self.view != view || self.route != route {
      (self.view, self.route, bytes) = (view, route, [:])
    }
    let wanted = Set(images.map { Data($0.hash) })
    bytes = bytes.filter { wanted.contains($0.key) }
    if !bytes.isEmpty { loaded(bytes) }
    var total = bytes.values.reduce(0) { $0 + $1.count }
    var failedBytes = 0
    var failures = 0
    for image in images.prefix(1024) {
      try Task.checkCancellation()
      guard failures < 8 else { break }
      let hash = Data(image.hash)
      guard hash.count == 32, bytes[hash] == nil else { continue }
      guard image.size <= 64 * 1024 * 1024,
            Int(image.size) <= 64 * 1024 * 1024 - total,
            Int(image.size) <= 64 * 1024 * 1024 - failedBytes else { continue }
      // One image that cannot be read (gone since its state, its bytes not its hash) leaves the others to read.
      let data: Data
      do { data = try await FilesLink.image(route, view: view, hash: hash, size: image.size) } catch let error as CancellationError { throw error } catch {
        failures += 1
        failedBytes += Int(image.size)
        diagnostic("Image read failed: \(String(describing: error))")
        continue
      }
      try Task.checkCancellation()
      guard self.view == view, self.route == route else { throw CancellationError() }
      bytes[hash] = data
      total += data.count
      loaded(bytes)
    }
  }
}
