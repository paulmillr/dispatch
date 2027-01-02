import DispatchCore
import AppKit
import SwiftUI

/// The tab's texts, apart from the views so the fast tests read them.
enum GitCommitsText {
    static func files(_ count: Int) -> String {
        "\(FilesFormatting.count(count)) \(count == 1 ? "file" : "files")"
    }

    /// The detail's "35 min ago", "3 hours ago", "2 days ago", "just now".
    static func ago(_ date: Date, at reference: Date) -> String {
        FilesFormatting.ago(date, at: reference, compact: false)
    }

    /// How the data layer keys a commit file's diff (`GitDiffState.key`).
    static func diffKey(hash: String, path: String) -> String { "\(hash):\(path)" }

}

/// The commits list's author column, shown as Files shows Modified and Size: the initials once the list has room for
/// them beside the subjects, the name (at most `nameLimit` characters) when it is wide.
enum GitAuthorColumn {
    enum Style: Equatable, Sendable { case hidden, initials, name }

    static func style(width: CGFloat, typography: AppTypography) -> Style {
        width >= GitCommitsView.wide ? .name : width >= typography.expanded(460) ? .initials : .hidden
    }
}

// MARK: Signatures

/// The selected commit's seal beside its author: "Signed" (or what is wrong with the signature) in the verdict's
/// colour, the signer and the key in its help; a spinner while it is checked.
struct GitSignatureBadge: View {
    let kind: GitSignatureKind
    let check: GitSignatureCheck?
    /// The glyph alone, its words a click away.
    var glyph = false
    @Environment(\.appTypography) private var typography

    var body: some View {
        let look = GitSignatureText.look(check)
        let detail = GitSignatureText.detail(check, kind: kind)
        HStack(spacing: 4) {
            if check == nil {
                ProgressView().controlSize(.mini)
            } else {
                Image(systemName: look.symbol).font(typography.symbol(.caption))
            }
            if !glyph { Text(verbatim: GitSignatureText.short(check)) }
        }
        .foregroundStyle(look.color)
        .fixedSize()
        .help(detail)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(check == nil ? detail : "\(GitSignatureText.short(check)) · \(detail)")
        .accessibilityIdentifier("git-commit-signature")
    }
}

/// The signature's words and look, apart from the views so the fast tests read them.
enum GitSignatureText {
    struct Look {
        let symbol: String
        let color: Color
    }

    @MainActor static func look(_ check: GitSignatureCheck?) -> Look {
        let palette = Chrome.content
        switch check?.verdict {
        case nil, .unsigned?, .unchecked?: return Look(symbol: "seal", color: palette.detail)
        // A key nobody certified draws an outline: the word and the glyph differ, not only the colour.
        case .good(let certified)?: return Look(symbol: certified ? "checkmark.seal.fill" : "checkmark.seal",
                                                color: certified ? palette.green : palette.secondary)
        case .bad?, .revokedKey?: return Look(symbol: "xmark.seal.fill", color: ChatThemeStore.shared.current.red)
        case .unknownKey?, .expiredSignature?, .expiredKey?: return Look(symbol: "exclamationmark.triangle.fill", color: palette.warning)
        }
    }

    /// The badge's words: "Verified" for a good signature from a certified key, "Signed · key not certified" for one
    /// from a key nobody vouched for, "Checking…" while it is checked, else what is wrong with it.
    static func short(_ check: GitSignatureCheck?) -> String {
        switch check?.verdict {
        case nil: "Checking…"
        case .good(true)?: "Verified"
        case .good(false)?: "Signed · key not certified"
        case .bad?: "Bad signature"
        case .unknownKey?: "Unknown key"
        case .expiredSignature?: "Expired signature"
        case .expiredKey?: "Expired key"
        case .revokedKey?: "Revoked key"
        case .unsigned?: "Not signed"
        case .unchecked?: "Unverified"
        }
    }

    static func detail(_ check: GitSignatureCheck?, kind: GitSignatureKind) -> String {
        GitSignatureExplanation.detail(check, kind: kind)
    }
}

