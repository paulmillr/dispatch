import DispatchCore
import DispatchLink
import DispatchWire
import Foundation
import os

/// The git tabs' reads (GitQueries) and the space header's branch on the new helper's git part: each is a key read once
/// (git.open, its first state, git.close) and its typed value as the app's models. git's arguments and output stay on
/// the host. The app still asks again on its own schedule (to delete with it: the part re-reads open keys and sends
/// what changed).
enum GitLink {
  /// The typed key boundary, shared by native transport and the portable read assertions. Git execution stays on the host.
  typealias Read = @Sendable (UInt64, String, Api.GitItem) async throws -> Api.GitState?
  /// Commits per page of a history, counted from the oldest (helper/plugins/git `Page`).
  static let page = 200

  /// A key's value, read once; nil: none (a page past the history's end). A failure is git's words as GitError.
  static func read(_ route: UInt64, root: String, item: Api.GitItem) async throws -> Api.GitState? {
    let (values, more) = AsyncStream<Api.GitUpdate?>.makeStream()
    let object = AppHelper.objects.open(route: route) { _, value in
      if case .git(.state(let update))? = value { more.yield(update) } else if value == nil { more.yield(nil) }
    }
    var result: Result<Api.GitState?, any Error> = .failure(LinkError.lost)
    var opened = false, cancelled = false
    let sent = OSAllocatedUnfairLock(initialState: false)
    do {
      try await AppHelper.call(Api.Commands.GitOpen.self, .init(object: object.id, key: .init(root: Array(root.utf8), item: item)),
                               route: route, epoch: object.epoch, numbered: { _ in sent.withLock { $0 = true } })
      opened = true
      for await update in values {
        guard let update else { throw LinkError.lost }
        result = .success(try value(update))
        break
      }
    } catch is CancellationError {
      cancelled = true
      result = .failure(CancellationError())
    } catch {
      result = .failure(error)
    }
    // The request includes its actual close, also on cancellation after `git.open` was numbered on the wire.
    if opened || (cancelled && sent.withLock { $0 }) {
      await AppHelper.release(object, Api.Commands.GitClose.self, .init(object: object.id), route: route)?.value
    } else {
      // Like Mux and Chat, a rejected open retires locally: the host never owned this object.
      AppHelper.objects.close(object)
    }
    return try result.get()
  }

  /// A key's values pushed as the helper's git part re-reads it (`git.open` stays alive until cancelled or the link
  /// ends, then closes with `git.close`).
  static func watch(_ item: Api.GitItem, route: UInt64, path: String) -> AsyncThrowingStream<Api.GitState?, any Error> {
    let (stream, continuation) = AsyncThrowingStream<Api.GitState?, any Error>.makeStream()
    let task = Task {
      let (updates, more) = AsyncStream<Api.GitUpdate?>.makeStream()
      let object = AppHelper.objects.open(route: route) { _, value in
        if case .git(.state(let update))? = value { more.yield(update) } else if value == nil { more.yield(nil) }
      }
      var opened = false, cancelled = false
      let sent = OSAllocatedUnfairLock(initialState: false)
      do {
        try await AppHelper.call(Api.Commands.GitOpen.self, .init(object: object.id, key: .init(root: Array(path.utf8), item: item)),
                                 route: route, epoch: object.epoch, numbered: { _ in sent.withLock { $0 = true } })
        opened = true
        for await update in updates {
          guard !Task.isCancelled else { break }
          guard let update else { throw LinkError.lost }
          continuation.yield(try value(update))
        }
        continuation.finish()
      } catch is CancellationError {
        cancelled = true
        continuation.finish()
      } catch {
        continuation.finish(throwing: error)
      }
      if opened || (cancelled && sent.withLock { $0 }) {
        await AppHelper.release(object, Api.Commands.GitClose.self, .init(object: object.id), route: route)?.value
      } else {
        AppHelper.objects.close(object)
      }
    }
    continuation.onTermination = { _ in task.cancel() }
    return stream
  }

  /// A key's state as the app takes it: git's failure as GitError or the helper's code; a state the helper replaced with
  /// its error because it was larger than its link carries is `HelperFailure.tooLarge`.
  static func value(_ update: Api.GitUpdate) throws -> Api.GitState? {
    if let error = update.error { throw HelperFailure.isTooLarge(error) ? HelperFailure.tooLarge : GitError.failed(error) }
    if case .failure(let failure)? = update.state {
      if failure.code == "too_large" || HelperFailure.isTooLarge(failure.message) { throw HelperFailure.tooLarge }
      if let code = failure.code { throw HelperFailure(code: code, message: failure.message) }
      throw failure.kind == .notRepository ? GitError.notRepository : GitError.failed(failure.message)
    }
    return update.state
  }

  /// A page of the log, newest first from `skip`: the part's pages (oldest-based) that hold it, cut to the window.
  /// `tip`: the commit a branch's history pages from (another branch shown), else HEAD's.
  static func log(_ route: UInt64, root: String, scope: GitLogScope, match: GitLogMatch, skip: Int, count: Int, tagged: Bool = false,
                  tip: String? = nil,
                  reading: Read = { try await read($0, root: $1, item: $2) }) async throws -> GitLogPage {
    let filter: Api.GitFilter = switch match {
    case .everything: .everything
    case .message(let text): .message(.init(text: text))
    case .author(let text): .author(.init(text: text))
    }
    let history = Api.GitHistory(all: scope == .all, filter: filter, tagged: tagged, tip: scope == .all ? nil : tip)
    guard case .count(let counted)? = try await reading(route, root, .count(history)) else { return GitLogPage(commits: [], exhausted: true) }
    let total = Int(counted.count)
    // Newest-first positions skip..<skip+count; page i holds positions total-min(total,(i+1)*page) ..< total-i*page.
    let window = min(skip, total)..<min(total, skip + count)
    guard !window.isEmpty else { return GitLogPage(commits: [], exhausted: true) }
    let pages = ((total - window.upperBound) / page)...((total - 1 - window.lowerBound) / page)
    var commits: [GitCommit] = [], truncated = counted.truncated
    for index in pages.reversed() {
      guard case .page(let read)? = try await reading(route, root, .page(.init(history: history, index: UInt32(index)))) else { break }
      commits += read.commits.map(commit)
      truncated = truncated || read.truncated
    }
    // The newest page read starts at position total - its end: the window's first commit is that far into them.
    let offset = window.lowerBound - (total - min(total, (pages.upperBound + 1) * page))
    let cut = Array(commits.dropFirst(max(0, offset)).prefix(window.count))
    return GitLogPage(commits: cut, exhausted: cut.isEmpty || (!truncated && window.upperBound >= total))
  }

  static func status(_ s: Api.GitStatus) -> GitPorcelain {
    GitPorcelain(branch: s.branch, head: s.head, upstream: s.upstream, ahead: Int(s.ahead), behind: Int(s.behind),
                 changes: s.changes.map(change), ignored: s.ignored, truncated: s.truncated, unscanned: s.unscanned)
  }

  static func change(_ c: Api.GitChange) -> GitChange {
    let kinds: [GitChangeKind] = [.modified, .added, .deleted, .renamed, .copied, .typeChanged, .untracked, .ignored]
    let areas: [GitChangeArea] = [.staged, .unstaged, .untracked]
    return GitChange(path: c.path, oldPath: c.oldPath, kind: nth(kinds, c.kind.rawValue) ?? .conflicted, area: nth(areas, c.area.rawValue) ?? .unstaged,
                     additions: c.additions.map(Int.init), deletions: c.deletions.map(Int.init), binary: c.binary)
  }

  static func diff(_ d: Api.GitDiff) -> GitDiff {
    GitDiff(path: d.path, oldPath: d.oldPath, text: d.text, binary: d.binary, oldSize: d.oldSize, newSize: d.newSize, truncated: d.truncated)
  }

  /// Keep the helper's complete model. Graph layout bounds its own visible lanes.
  static func commit(_ c: Api.GitLogCommit) -> GitCommit {
    return GitCommit(hash: c.hash, parents: c.parents, subject: c.subject, body: c.body, author: c.author, email: c.email,
                     date: Date(timeIntervalSince1970: TimeInterval(c.date)), refs: c.refs.compactMap(ref), signature: c.signature.flatMap(signature),
                     zone: c.zone, committer: c.committer.map { GitPerson(name: $0.name, email: $0.email,
                                                                         date: Date(timeIntervalSince1970: TimeInterval($0.date)), zone: $0.zone) })
  }

  static func signature(_ kind: Api.GitSignatureKind) -> GitSignatureKind? { nth([.gpg, .ssh, .x509], kind.rawValue) }

  /// The `index`th of a wire enum's cases as the app's; nil: one this app does not know.
  static func nth<T>(_ cases: [T], _ index: UInt16) -> T? { cases.indices.contains(Int(index)) ? cases[Int(index)] : nil }

  static func check(_ s: Api.GitSignatureCheck) -> GitSignatureCheck {
    let verdicts: [GitSignatureCheck.Verdict] = [.good(certified: s.certified), .bad, .unknownKey, .expiredSignature, .expiredKey, .revokedKey, .unsigned]
    let verdict = nth(verdicts, s.verdict.rawValue) ?? .unchecked(s.message ?? "git gave no verdict")
    return GitSignatureCheck(verdict: verdict, kind: s.kind.flatMap(signature), signer: s.signer, key: s.key)
  }

  static func ref(_ r: Api.GitRef) -> GitRef? {
    let kinds: [GitRefKind] = [.head, .branch, .remote, .tag]
    return nth(kinds, r.kind.rawValue).map { GitRef(name: r.name, kind: $0, current: r.current) }
  }

  static func ref(_ r: Api.GitRefRecord) -> GitRefRecord {
    GitRefRecord(refname: r.refname, hash: r.hash, head: r.head, ref: r.reference.flatMap(ref))
  }

  /// The key of a commit's file: a merge's against its first parent, as its counts are.
  static func file(_ commit: GitCommit, path: String, oldPath: String?) -> Api.GitCommitFile {
    .init(commit: .init(hash: commit.hash, merge: commit.parents.count > 1 ? commit.parents.first : nil), paths: .init(path: path, old: oldPath))
  }
}

extension FilesEndpoint {
  /// The new helper's route for this endpoint's files and git (0: the local helper); nil: the old helper's link.
  var route: UInt64? {
    switch self {
    case .local: 0
    case .remote(let id): AppHelper.routes.withLock { $0[id] }
    }
  }
}
