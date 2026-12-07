import Foundation

// The models and readers compiled alongside this file are copied unchanged from Dispatch. Only wire mapping lives
// here; assertions compare the original Swift result to Rust's whole result on the same input.
func change(_ value: GitChange) -> Api.GitChange {
    let kinds: [GitChangeKind] = [.modified, .added, .deleted, .renamed, .copied, .typeChanged, .untracked, .ignored, .conflicted]
    let areas: [GitChangeArea] = [.staged, .unstaged, .untracked]
    return Api.GitChange(path: value.path, oldPath: value.oldPath,
        kind: .init(rawValue: UInt16(kinds.firstIndex(of: value.kind)!)),
        area: .init(rawValue: UInt16(areas.firstIndex(of: value.area)!)),
        additions: value.additions.map(UInt32.init), deletions: value.deletions.map(UInt32.init),
        binary: value.binary, representable: value.representable)
}

func ref(_ value: GitRef) -> Api.GitRef {
    let kinds: [GitRefKind] = [.head, .branch, .remote, .tag]
    return Api.GitRef(name: value.name, kind: .init(rawValue: UInt16(kinds.firstIndex(of: value.kind)!)), current: value.current)
}

func kind(_ value: GitSignatureKind) -> Api.GitSignatureKind {
    .init(rawValue: UInt16([GitSignatureKind.gpg, .ssh, .x509].firstIndex(of: value)!))
}

func commit(_ value: GitCommit) -> Api.GitLogCommit {
    Api.GitLogCommit(hash: value.hash, parents: value.parents, subject: value.subject, body: value.body,
        author: value.author, email: value.email, date: Int64(value.date.timeIntervalSince1970),
        refs: value.refs.map(ref), signature: value.signature.map(kind))
}

func diff(_ value: GitDiff) -> Api.GitDiff {
    Api.GitDiff(path: value.path, oldPath: value.oldPath, text: value.text, binary: value.binary,
        oldSize: value.oldSize, newSize: value.newSize, truncated: value.truncated)
}

func check(_ value: GitSignatureCheck) -> Api.GitSignatureCheck {
    let verdict: Api.GitVerdict
    var certified = false
    var message: String?
    switch value.verdict {
    case .good(let trusted): verdict = .good; certified = trusted
    case .bad: verdict = .bad
    case .unknownKey: verdict = .unknownKey
    case .expiredSignature: verdict = .expiredSignature
    case .expiredKey: verdict = .expiredKey
    case .revokedKey: verdict = .revokedKey
    case .unsigned: verdict = .unsigned
    case .unchecked(let reason): verdict = .unchecked; message = reason
    }
    return Api.GitSignatureCheck(verdict: verdict, certified: certified, kind: value.kind.map(kind),
        signer: value.signer, key: value.key, message: message)
}

func emit(_ name: String, _ item: Api.GitItem, _ inputs: [GitOutput], _ expected: [Api.GitState]) {
    let output = FileHandle.standardOutput
    func line(_ text: String) { output.write(Data((text + "\n").utf8)) }
    let encoded = item.encoded()
    line("\(name) \(encoded.count) \(inputs.count) \(expected.count)")
    output.write(Data(encoded)); line("")
    for input in inputs {
        line("\(input.status) \(input.truncated ? 1 : 0) \(input.output.utf8.count)")
        output.write(Data(input.output.utf8)); line("")
    }
    for value in expected {
        let bytes = value.encoded()
        line(String(bytes.count)); output.write(Data(bytes)); line("")
    }
}

@main struct Oracle {
    static func main() {
        func ok(_ text: String, _ cut: Bool = false) -> GitOutput { GitOutput(status: 0, output: text, truncated: cut) }
        for (name, text, cut) in [("status", Recorded.status, false), ("status-cut", String(Recorded.status.dropLast(6)), true),
                                  ("conflict", Recorded.conflict, false), ("initial", Recorded.initial, false), ("detached", Recorded.detached, false)] {
            let status = GitParsers.porcelain(text)
            let counts = [GitParsers.numstat(Recorded.stagedNumstat), GitParsers.numstat(Recorded.unstagedNumstat)]
            let changes = status.changes.map { original in
                var value = original
                let area = original.area == .staged ? 0 : 1
                if original.area != .untracked, let count = counts[area].last(where: { $0.path == original.path }) {
                    value.additions = count.additions; value.deletions = count.deletions; value.binary = count.binary
                }
                return change(value)
            }
            let expected = Api.GitStatus(branch: status.branch, head: status.head, upstream: status.upstream,
                ahead: UInt32(status.ahead), behind: UInt32(status.behind), changes: changes, ignored: status.ignored, truncated: cut)
            emit(name, .status, [ok(text, cut), ok(Recorded.unstagedNumstat), ok(Recorded.stagedNumstat)], [.status(expected)])
        }
        let refs = GitParsers.refs(Recorded.refs).map { Api.GitRefRecord(refname: $0.refname, hash: $0.hash, head: $0.head, reference: $0.ref.map(ref)) }
        let hash = "8c55745e219a449f587bbd4ad476d0f376670a0d"
        emit("refs", .branches, [ok(Recorded.refs), ok(hash + "\n")], [.branches(.init(refs: refs, head: hash))])
        emit("refs-cut", .branches, [ok("refs/heads/main\t" + hash + "\t*\n", true), GitOutput(status: 128, output: "fatal: Needed a single revision\n", truncated: false)], [.branches(.init(truncated: true))])
        let page = Api.GitItem.page(.init(history: .init(), index: 0))
        for (name, text, cut) in [("log", Recorded.log, false), ("log-cut", String(Recorded.log.dropLast(30)), true), ("detached-log", Recorded.detachedLog, false)] {
            emit(name, page, [ok(text, cut), ok("")], [.page(.init(commits: GitParsers.log(text).map(commit), truncated: cut))])
        }
        let parent = "7b984b71ab4bcb7cb46ccfa9ffde329d32f8d0b8"
        let good = [hash, parent, "Ivan", "ivan@example.com", "1760000000", "", "Fix", ""]
        for (index, value) in [(0, "8c55745"), (0, "--all"), (0, String(repeating: "\u{FF10}", count: 40)), (1, "HEAD~1"), (1, parent + " 7b984b7"), (4, "1e9"), (4, "nan"), (4, "Ivan"), (2, "Iv\u{1f}an")] {
            var fields = good; fields[index] = value
            let text = fields.joined(separator: "\u{1f}") + "\0\n"
            emit("shift-\(index)-\(value.utf8.count)", page, [ok(text), ok("")], [.page(.init(commits: GitParsers.log(text).map(commit)))])
        }
        let fake = "\u{1e}\n" + [parent, "", "Mallory", "m@example.com", "1760009999", "HEAD -> main", "Release", ""].joined(separator: "\u{1f}") + "\u{1e}\n"
        var forged = good; forged[7] = "Body" + fake
        let text = forged.joined(separator: "\u{1f}") + "\0\n"
        emit("forged", page, [ok(text), ok("")], [.page(.init(commits: GitParsers.log(text).map(commit)))])
        for (name, shown, letters, merge) in [("detail", Recorded.show, "", false), ("detail-initial", Recorded.showInitial, "", false),
                ("detail-rename", Recorded.showRename, "", false), ("detail-letters", Recorded.showLettersNumstat, Recorded.showLetters, false),
                ("detail-merge", Recorded.mergeNumstat, Recorded.mergeDiffLetters, true), ("detail-combined", Recorded.showMerge, Recorded.mergeShowLetters, false)] {
            let detail = GitParsers.commitDetail(shown, letters: merge ? GitParsers.nameStatus(letters) : GitParsers.commitNameStatus(letters))!
            let key = Api.GitCommit(hash: detail.commit.hash, merge: merge ? detail.commit.parents[0] : nil)
            emit(name, .commit(key), [ok(shown), ok(letters)], [.commit(.init(commit: commit(detail.commit), files: detail.files.map(change)))])
        }
        let paths = Api.GitPaths(path: "src/routes/billing.ts")
        let changed = Api.GitItem.change(.init(cached: false, paths: paths))
        for (name, text, cut) in [("diff-whole", Recorded.wholeDiff, false), ("diff-staged", Recorded.stagedDiff, false),
                ("diff-cut", Recorded.unstagedDiff, true), ("diff-rename", Recorded.renameDiff, false),
                ("diff-spaces", Recorded.showRenameDiff, false), ("diff-quoted", Recorded.quotedDiff, false),
                ("diff-combined", Recorded.ccDiff, false), ("diff-deleted", Recorded.deletedDiff, false), ("diff-empty", "", false)] {
            emit(name, changed, [ok(text, cut)], GitParsers.diffs(text, truncated: cut).map { .diff(diff($0)) })
        }
        var binary = GitParsers.diffs(Recorded.binaryDiff).last!
        let sizes = GitParsers.binarySizes(Recorded.binaryStat)!
        binary.oldSize = sizes.old; binary.newSize = sizes.new
        emit("binary", .change(.init(cached: false, paths: .init(path: "logo.png"))), [ok(Recorded.binaryDiff), ok(Recorded.binaryStat)], [.diff(diff(binary))])
        let source = Api.GitItem.source(.init(commit: .init(hash: hash), paths: paths))
        for (name, patch) in [("source", "diff --git a/a.ts b/a.ts\nindex 1..2 100644\n--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1,3 @@\n keep\n-gone\n+new\n +plus kept\n"),
            ("source-nonewline", "@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n"),
            ("source-added", "@@ -0,0 +1,2 @@\n+a\n+b\n")] {
            emit(name, source, [ok(patch)], [.source(.init(text: GitParsers.newSide(patch)!))])
        }
        let goodSignature = "[GNUPG:] NEWSIG paul@paulmillr.com\n[GNUPG:] KEY_CONSIDERED 78A89CD10959782E23FF8447697079DA6878B89B 0\n[GNUPG:] GOODSIG 697079DA6878B89B Paul Miller <paul@paulmillr.com>\n[GNUPG:] VALIDSIG 78A89CD10959782E23FF8447697079DA6878B89B 2026-10-18 1792363575 0 4 0 22 10 00 78A89CD10959782E23FF8447697079DA6878B89B\n[GNUPG:] TRUST_ULTIMATE 0 pgp paul@paulmillr.com"
        for (index, pair) in [(goodSignature, Int64(0)), (goodSignature.replacingOccurrences(of: "TRUST_ULTIMATE", with: "TRUST_UNDEFINED"), 0),
            ("[GNUPG:] NEWSIG\n[GNUPG:] BADSIG 697079DA6878B89B Paul <p@x>", 1),
            ("[GNUPG:] ERRSIG 697079DA6878B89B 22 10 00 1 9 -\n[GNUPG:] NO_PUBKEY 697079DA6878B89B", 1),
            ("[GNUPG:] EXPKEYSIG 6978 Paul <p@x>", 1), ("[GNUPG:] REVKEYSIG 6978 Paul <p@x>", 1),
            ("Good \"git\" signature for paul@x.com with ED25519 key SHA256:abcDEF", 0), ("No principal matched.", 1), ("", 1),
            ("error: cannot run /nonexistent: No such file or directory", 1)].enumerated() {
            emit("check-\(index)", .signature(.init(hash: hash)), [GitOutput(status: pair.1, output: pair.0, truncated: false)], [.signature(check(GitParsers.signatureCheck(pair.0, status: pair.1)))])
        }
        let a = String(repeating: "a", count: 40), b = String(repeating: "b", count: 40), c = String(repeating: "c", count: 40)
        let raw = "commit \(a)\ntree 1111111111111111111111111111111111111111\nauthor P <p@x> 1 +0000\ncommitter P <p@x> 1 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAABCAAdFiEE\n -----END PGP SIGNATURE-----\n\n    Signed with gpg\n\ncommit \(b)\ntree 1111111111111111111111111111111111111111\ngpgsig -----BEGIN SSH SIGNATURE-----\n U1NIU0lH\n -----END SSH SIGNATURE-----\n\n    Signed with ssh\n\ncommit \(c)\ntree 1111111111111111111111111111111111111111\n\n    gpgsig -----BEGIN PGP SIGNATURE----- in a message is not a header"
        let signed = GitParsers.signatures(raw)
        emit("signatures", page, [ok(raw)], [.page(.init(commits: signed.keys.sorted().map { Api.GitLogCommit(hash: $0, signature: kind(signed[$0]!)) }))])
    }
}
