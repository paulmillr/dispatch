import DispatchCore
import SwiftUI
import UIKit

/// An unfolded commit's button: a glass capsule around its words.
struct CommitGlass: ViewModifier {
    enum Place {
        /// At the row's end, around words that stay where the row had them.
        case row
        /// In a line of its own, the capsule's edge where the line starts.
        case inset
    }
    let place: Place
    /// How far the capsule reaches past the words.
    static let width: CGFloat = 10, height: CGFloat = 5

    func body(content: Content) -> some View {
        content
            // A colour of its own: a hierarchical style inside the row's would be fainter than the words it stands for.
            .foregroundStyle(Color(uiColor: .label).opacity(0.72))
            .padding(.horizontal, Self.width).padding(.vertical, Self.height)
            .glassEffect(.regular.interactive(), in: Capsule())
            // A finger's room around a capsule as tall as its words.
            .contentShape(Rectangle().inset(by: -7))
            .padding(.horizontal, place == .row ? -Self.width : 0).padding(.vertical, place == .row ? -Self.height : 0)
    }
}

/// The unfolded commit's hash, author, signature or age, as the other rows have them: the hash is a menu of copies, the
/// others open who made the commit, what its signature says, or when it was made, in full.
struct CommitEndButton<Label: View>: View {
    enum Subject: String { case hash, author, signature, date }
    let log: CommitsLog
    let commit: GitCommit
    let subject: Subject
    var glass = CommitGlass.Place.row
    /// The signature has a button of its own beside the author's.
    var apart = false
    let patched: (CommitsLog.Patch) -> Void
    @ViewBuilder let label: Label
    @State private var shown = false

    var body: some View {
        Group {
            if subject == .hash {
                Menu { CommitMenuItems(log: log, commit: commit, patched: patched) } label: { label.modifier(CommitGlass(place: glass)) }
                    .menuOrder(.fixed)
            } else {
                Button { shown = true } label: { label.modifier(CommitGlass(place: glass)) }
                    .popover(isPresented: $shown) {
                        Group {
                            if subject == .date { CommitTimes(commit: commit) } else {
                                CommitFactPopover(log: log, commit: commit, subject: subject == .signature ? .signature : .author, apart: apart)
                            }
                        }
                        .presentationCompactAdaptation(.popover)
                    }
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(spoken.label)
        .accessibilityHint(spoken.hint)
        .accessibilityIdentifier("commit-\(subject.rawValue)")
    }

    private var spoken: (label: String, hint: String) {
        let signature = CommitSignatureText.look(kind: commit.signature, check: log.checks[commit.hash]).text
        return switch subject {
        case .hash: (commit.short, "Copies the hash, subject or patch")
        case .author: (commit.signature == nil || apart ? commit.author : commit.author + ", " + signature, "Shows who made the commit")
        case .signature: (signature, "Shows the commit’s signature")
        case .date: (CommitsText.spokenAge(commit.date, now: Date()), "Shows when the commit was made")
        }
    }
}

/// Copy the hash, the subject, or the whole patch (read from the host when asked; a merge's against its first parent, as
/// its files are listed). A patch cut short or not read says so (`patched`).
struct CommitMenuItems: View {
    let log: CommitsLog
    let commit: GitCommit
    let patched: (CommitsLog.Patch) -> Void

    var body: some View {
        Button("Copy hash", systemImage: "number") { UIPasteboard.general.string = commit.hash }
        Button("Copy subject", systemImage: "text.quote") { UIPasteboard.general.string = commit.subject }
        Button("Copy patch", systemImage: "doc.on.doc") {
            Task {
                let result = await log.copyPatch(commit.hash) { UIPasteboard.general.string = $0 }
                if result != .copied { patched(result) }
            }
        }
        .disabled(log.queries == nil)
    }

    /// Copy patch's alert: only when the patch was cut or could not be read.
    static func title(_ patch: CommitsLog.Patch) -> String {
        switch patch {
        case .copied: "Copied"
        case .cut: "Patch copied in part"
        case .failed: "Couldn’t copy the patch"
        }
    }

    static func message(_ patch: CommitsLog.Patch) -> String {
        switch patch {
        case .copied: ""
        case .cut(let bytes):
            "The patch is longer than the helper sends at once: its first \(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)), whole lines, were copied."
        case .failed(let message): message
        }
    }
}

/// The signature's verdict as a badge beside the author's name: the verdict's seal in its colour (green when a trusted
/// key signed it; uncertified, unknown, expired, revoked and bad signatures in theirs), a spinner while it is checked.
/// The Author popover says the verdict in the Mac's words (`CommitSignatureText`).
struct CommitSignatureBadge: View {
    let kind: GitSignatureKind
    let check: GitSignatureCheck?

    var body: some View {
        let look = CommitSignatureText.look(kind: kind, check: check)
        Group {
            if check == nil {
                ProgressView().controlSize(.mini)
            } else {
                Image(systemName: look.symbol)
            }
        }
        .font(.footnote.weight(.semibold))
        .foregroundStyle(look.tone.color)
        .accessibilityLabel(look.text)
        .accessibilityIdentifier("commit-signature")
    }
}

/// The signature's words and look, apart from the views so the tests read them.
enum CommitSignatureText {
    enum Tone: Equatable {
        case good, plain, warning, bad, faint
        var color: Color {
            switch self {
            case .good: .added
            case .plain: .secondary
            case .warning: .caution
            case .bad: .destructive
            case .faint: Color(uiColor: .tertiaryLabel)
            }
        }
    }

    struct Look: Equatable {
        let symbol: String
        let text: String
        let tone: Tone
    }

    static func look(kind: GitSignatureKind?, check: GitSignatureCheck?) -> Look {
        guard let kind else { return Look(symbol: "seal", text: "Not signed", tone: .faint) }
        let name = (check?.kind ?? kind).title
        switch check?.verdict {
        case nil: return Look(symbol: "seal", text: "Signed · \(name) key", tone: .plain)
        case .good(true)?: return Look(symbol: "checkmark.seal.fill", text: "Signed · \(name) key", tone: .good)
        case .good(false)?: return Look(symbol: "checkmark.seal", text: "Signed · \(name) key, not certified", tone: .plain)
        case .bad?: return Look(symbol: "xmark.seal.fill", text: "Bad signature · \(name)", tone: .bad)
        case .revokedKey?: return Look(symbol: "xmark.seal.fill", text: "Revoked key · \(name)", tone: .bad)
        case .unknownKey?: return Look(symbol: "exclamationmark.triangle.fill", text: "Unknown key · \(name)", tone: .warning)
        case .expiredSignature?: return Look(symbol: "exclamationmark.triangle.fill", text: "Expired signature · \(name)", tone: .warning)
        case .expiredKey?: return Look(symbol: "exclamationmark.triangle.fill", text: "Expired key · \(name)", tone: .warning)
        case .unsigned?: return Look(symbol: "seal", text: "Not signed", tone: .faint)
        case .unchecked?: return Look(symbol: "seal", text: "Unverified · \(name) key", tone: .plain)
        }
    }

    static func detail(_ check: GitSignatureCheck?, kind: GitSignatureKind) -> String {
        GitSignatureExplanation.detail(check, kind: kind)
    }
}

/// What an unfolded commit's buttons say, apart from the views so the tests read them.
enum CommitFacts {
    enum Subject { case author, signature }

    /// A popover's lines: a title and the text under it.
    struct Fact: Equatable {
        var title: String
        var text: String
    }

    /// The author's: "Sam Example <sam@example.com>", the committer when another person committed it, and the signature
    /// unless it has a button of its own (`apart`). The signature's: its verdict and details.
    static func facts(_ subject: Subject, commit: GitCommit, check: GitSignatureCheck?, apart: Bool = false) -> [Fact] {
        switch subject {
        case .author:
            var facts = [Fact(title: "Author", text: person(commit.author, commit.email))]
            if let committer = commit.distinctCommitter, committer.name != commit.author || committer.email != commit.email {
                facts.append(Fact(title: "Committer", text: person(committer.name, committer.email)))
            }
            return facts + (apart ? [] : self.facts(.signature, commit: commit, check: check))
        case .signature:
            guard let kind = commit.signature else { return [Fact(title: "Not signed", text: "")] }
            return [Fact(title: CommitSignatureText.look(kind: kind, check: check).text, text: CommitSignatureText.detail(check, kind: kind))]
        }
    }

    private static func person(_ name: String, _ email: String) -> String { email.isEmpty ? name : "\(name) <\(email)>" }
}

/// What a tap on the author or signature shows (`CommitFacts.facts`), selectable; the signature's line in its colour,
/// with Check again when the check got no answer.
struct CommitFactPopover: View {
    let log: CommitsLog
    let commit: GitCommit
    let subject: CommitFacts.Subject
    let apart: Bool

    var body: some View {
        let check = log.checks[commit.hash], facts = CommitFacts.facts(subject, commit: commit, check: check, apart: apart)
        let signed = subject == .signature || (subject == .author && !apart)
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(facts.enumerated()), id: \.offset) { index, fact in
                let signature = signed && index == facts.count - 1
                VStack(alignment: .leading, spacing: 3) {
                    if signature {
                        let look = CommitSignatureText.look(kind: commit.signature, check: check)
                        Label(fact.title, systemImage: look.symbol).font(.footnote.weight(.semibold)).foregroundStyle(look.tone.color)
                    } else {
                        Text(fact.title).font(.footnote).foregroundStyle(.secondary)
                    }
                    if !fact.text.isEmpty {
                        Text(fact.text)
                            .font(signature ? .footnote : .subheadline)
                            .foregroundStyle(signature ? .secondary : .primary)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                }
                .accessibilityElement(children: .combine)
            }
            if signed, commit.signature != nil, log.unanswered.contains(commit.hash) {
                Button("Check the signature again") { log.checkAgain(commit.hash) }
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(Color.dispatchPink)
                    .buttonStyle(.plain)
            }
        }
        .padding(16)
        .frame(minWidth: 240, maxWidth: 340, alignment: .leading)
    }
}

/// What a tap on the age shows: when the commit was written, and committed where that was later, a line each in this phone's
/// time.
struct CommitTimes: View {
    let commit: GitCommit

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(GitWhen.events(commit)) { event in
                if event.kind == .committed { MobileHairline() }
                row(event)
            }
        }
        .padding(.vertical, 6)
        .frame(minWidth: 270, maxWidth: 340, alignment: .leading)
    }

    private func row(_ event: GitWhen.Event) -> some View {
        let now = System.date(), words = GitWhen.words(event.date, now: now), age = CommitsText.spokenAge(event.date, now: now), theirs = GitWhen.author(event)
        return HStack(alignment: .firstTextBaseline, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(event.title).font(.footnote).foregroundStyle(.secondary)
                Text(words).font(.subheadline)
                if let theirs { Text(theirs).font(.footnote).foregroundStyle(.secondary) }
            }
            Spacer(minLength: 12)
            Text(age).font(.footnote).foregroundStyle(.secondary)
        }
        .textSelection(.enabled)
        .padding(.horizontal, 16).padding(.vertical, 9)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([event.title, words, age, theirs].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isStaticText)
        .accessibilityIdentifier("commit-\(event.kind.rawValue)")
    }
}
