import DispatchCore
import SwiftUI
import UIKit

/// What the rows say at their end, by the list's width, as on the Mac: the author's name in a wide list, initials in one
/// of a tablet's column, nothing on a phone, whose unfolded commit has the name in the line under its title.
struct CommitColumns: Equatable {
    enum Author { case hidden, initials, name }
    var author = Author.hidden
    /// The names' room: the longest's, up to `most`.
    var width: CGFloat = 0
    /// A commit in the log is signed: a wide row leaves room for the glyph an open one has after its author.
    var signed = false

    static let most: CGFloat = 120

    @MainActor init(width: CGFloat, commits: [GitCommit], type: DynamicTypeSize) {
        author = width >= CommitsListView.wide ? .name : width >= 460 ? .initials : .hidden
        guard author == .name else { return }
        signed = commits.contains { $0.signature != nil }
        let font = CommitFont.of(.subheadline, type)
        var widest: CGFloat = 0
        for name in Set(commits.map(\.author)) where widest < Self.most {
            widest = max(widest, (name as NSString).size(withAttributes: [.font: font]).width.rounded(.up) + 2)
        }
        self.width = min(widest, Self.most)
    }

    var wide: Bool { author == .name }
}

/// The fonts that texts are measured in, as the view draws them.
enum CommitFont {
    static func of(_ style: UIFont.TextStyle, _ type: DynamicTypeSize) -> UIFont {
        UIFont.preferredFont(forTextStyle: style, compatibleWith: UITraitCollection(preferredContentSizeCategory: UIContentSizeCategory(type)))
    }
}

/// A commit's row: its dot on the line, its title and age, and its author as there is room (`CommitColumns`); once open
/// its whole title, and the author and age as buttons. What is not committed has a ring.
struct CommitRow: View {
    let log: CommitsLog
    let id: String
    /// Nil: the uncommitted changes.
    let commit: GitCommit?
    let size: GitCommitSize?
    let rail: GitRail
    let text: CGFloat
    var release = false
    /// The trunk named right over the row.
    var under: String? = nil
    let open: Bool
    let columns: CommitColumns
    let height: CGFloat
    /// A copied patch that was cut, or failed.
    let patched: (CommitsLog.Patch) -> Void
    let choose: () -> Void
    @Environment(\.dynamicTypeSize) private var type
    @ScaledMetric(relativeTo: .subheadline) private var initials: CGFloat = 26
    @ScaledMetric(relativeTo: .subheadline) private var mark: CGFloat = 16
    @ScaledMetric(relativeTo: .subheadline) private var age: CGFloat = 32

    static let uncommitted = "Not committed"
    private var name: String { commit?.subject ?? Self.uncommitted }

    var body: some View {
        // The branch shown says its commits' sizes; another's dots are all alike, in its lane's colour.
        let plain = commit != nil && rail.other
        let side = plain ? CommitDot.plain : CommitDot.side(size, uncommitted: commit == nil)
        let picked = open || log.pending == id
        let refs = GitHistory.unsaid(commit?.refs ?? [], under: under, sections: log.sectioned, own: true)
        let tags = refs.filter { $0.kind == .tag }
        Button(action: choose) {
            HStack(alignment: .firstTextBaseline, spacing: 9) {
                // Only its weight tells an open commit: its row stays as it is.
                (release ? Text("\(Image(systemName: "tag")) \(name)") : Text(verbatim: name))
                    .font(.body.weight(picked || release ? .semibold : .regular))
                    .foregroundStyle(.primary)
                    .lineLimit(open ? 5 : 1)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                if !open, !tags.isEmpty {
                    CommitRefWords(refs: tags).font(.subheadline).frame(maxWidth: 110, alignment: .leading).layoutPriority(1)
                }
                Spacer(minLength: 6)
                // Only that a branch is here: its name shows once the commit is open.
                if refs.count > tags.count, !(open && columns.wide) {
                    Image(systemName: "arrow.triangle.branch").font(.caption).foregroundStyle(.secondary)
                }
                // An open commit's are buttons over the row, which keeps their room.
                ends { words, _ in AnyView(words) }
                    .opacity(open && commit != nil ? 0 : 1)
            }
            .padding(.leading, text).padding(.trailing, CommitsListView.trailing)
            .padding(.vertical, open ? pad : 0)
            .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
            .background(alignment: .topLeading) {
                ZStack(alignment: .topLeading) {
                    rail.part(.commit(y: height / 2, side: side))
                    Group {
                        if plain { Circle().fill(rail.color).frame(width: side, height: side) }
                        else { CommitDot(size: size, uncommitted: commit == nil, line: rail.color) }
                    }
                    .offset(x: rail.dot - side / 2, y: height / 2 - side / 2)
                }
                .accessibilityHidden(true)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(CommitRowStyle())
        .contextMenu {
            if let commit { CommitMenuItems(log: log, commit: commit, patched: patched) }
        }
        .accessibilityAddTraits(open ? .isSelected : [])
        .accessibilityLabel(commit.map { Self.spoken($0, size: size, release: release, now: Date()) }
            ?? [Self.uncommitted, Self.spoken(size)].filter { !$0.isEmpty }.joined(separator: ", "))
        .accessibilityHint(open ? "Hides the changed files" : "Shows the changed files")
        .accessibilityIdentifier(commit.map { "commit-\($0.short)" } ?? "commits-uncommitted")
        .overlay(alignment: .topTrailing) {
            if open, let commit {
                HStack(alignment: .firstTextBaseline, spacing: 9) {
                    // The title's line, for its baseline.
                    Text(verbatim: " ").font(.body.weight(.semibold)).accessibilityHidden(true)
                    ends { words, subject in
                        AnyView(CommitEndButton(log: log, commit: commit, subject: subject, apart: columns.wide, patched: patched) { words })
                    }
                }
                .padding(.top, pad).padding(.trailing, CommitsListView.trailing)
            }
        }
    }

    /// Over a title's first line, so that it stands at the dot however many follow.
    private var pad: CGFloat { max(0, (height - CommitFont.of(.body, type).lineHeight) / 2) }

    /// The row's end: the hash (once open, in a wide list), the author, a signature's room and the age, each given to
    /// `part`, so that the open commit's buttons stand where the row had its words.
    @ViewBuilder private func ends(_ part: @escaping (AnyView, CommitEndButton<AnyView>.Subject) -> AnyView) -> some View {
        // Two capsules reach into the room between them.
        let apart = 2 * CommitGlass.width
        HStack(alignment: .firstTextBaseline, spacing: 9) {
            if let commit {
                if columns.wide, open { part(AnyView(Text(verbatim: commit.short).monospacedDigit()), .hash).fixedSize().padding(.trailing, apart) }
                switch columns.author {
                case .hidden: EmptyView()
                case .initials:
                    part(AnyView(Text(verbatim: GitPerson.initials(commit.author))), .author).fixedSize()
                        .frame(width: initials, alignment: .leading).padding(.trailing, apart - 3)
                case .name:
                    part(AnyView(Text(verbatim: commit.author).truncationMode(.tail)), .author).frame(width: columns.width, alignment: .leading)
                }
                if columns.wide, columns.signed {
                    Group {
                        let room = Text(verbatim: " ").frame(width: mark)
                        if open, let kind = commit.signature {
                            part(AnyView(room.overlay { CommitSignatureBadge(kind: kind, check: log.checks[commit.hash]) }), .signature)
                        } else {
                            room.accessibilityHidden(true)
                        }
                    }
                    .padding(.leading, apart - 3)
                }
            }
            Group {
                if let commit {
                    part(AnyView(TimelineView(.periodic(from: .now, by: 60)) { Text(CommitsText.age(commit.date, now: $0.date)) }), .date)
                } else {
                    Text("now")
                }
            }
            .frame(minWidth: age, alignment: .trailing)
            .fixedSize()
        }
        .font(.subheadline)
        .monospacedDigit()
        .foregroundStyle(.secondary)
        .lineLimit(1)
    }

    static func spoken(_ commit: GitCommit, size: GitCommitSize? = nil, release: Bool = false, now: Date) -> String {
        var parts = [release ? "Release " + commit.subject : commit.subject, spoken(size), commit.author, CommitsText.spokenAge(commit.date, now: now)]
        if commit.parents.count > 1 { parts.append("merge") }
        if commit.signature != nil { parts.append("signed") }
        parts.append(commit.refs.map(\.name).joined(separator: ", "))
        return parts.filter { !$0.isEmpty }.joined(separator: ", ")
    }

    /// "4 files, 61 added, 9 deleted": what the dot stands for.
    static func spoken(_ size: GitCommitSize?) -> String {
        guard let size else { return "" }
        return [CommitFiles.count(size.files), MobileCounts.spoken(added: size.additions, deleted: size.deletions)]
            .filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

/// The lens behind a row while it is pressed, as a list cell's highlight.
struct CommitRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background { if configuration.isPressed { Color.lens } }
            .hoverEffect(.highlight)
    }
}

/// A commit's place on the history's line and its size in one mark (`GitSizePie`): wider with the lines it changed. A
/// ring for what is not committed. Until its size is read a small dot in its line's colour.
struct CommitDot: View {
    let size: GitCommitSize?
    let uncommitted: Bool
    let line: Color

    /// The widest dot, and one of another branch.
    static let widest: CGFloat = 13, plain: CGFloat = 9

    static func side(_ size: GitCommitSize?, uncommitted: Bool) -> CGFloat {
        // A ring's middle is empty: a little wider it weighs as much as a dot.
        min(widest, 7 + 6 * (size?.share ?? 0) + (uncommitted ? 3 : 0))
    }

    var body: some View {
        let side = Self.side(size, uncommitted: uncommitted)
        Group {
            if uncommitted { mark.mask { Circle().strokeBorder(lineWidth: 2.5) } } else { mark }
        }
        .frame(width: side, height: side)
    }

    @ViewBuilder private var mark: some View {
        if let size, size.lines > 0 { GitSizePie(size: size, added: .added, removed: .removed) } else { Circle().fill(line) }
    }
}

/// Over a section of the history: main's name where the branch left it, a tag's over the commits it was first to hold.
/// Only some room over a release's own commit, which says its tag itself.
struct CommitHeading: View {
    let heading: GitHistory.Heading
    let rail: GitRail
    let text: CGFloat
    @ScaledMetric(relativeTo: .footnote) private var tall: CGFloat = 36
    @ScaledMetric(relativeTo: .footnote) private var short: CGFloat = 12

    var body: some View {
        let tags = heading.tags.joined(separator: ", "), empty = heading.trunk == nil && tags.isEmpty
        HStack(spacing: 5) {
            if let trunk = heading.trunk { Text(verbatim: trunk).padding(.trailing, tags.isEmpty ? 0 : 5) }
            if !tags.isEmpty {
                Image(systemName: "tag").font(.caption2)
                Text(verbatim: tags).truncationMode(.middle)
            }
        }
        .font(.footnote)
        .foregroundStyle(.secondary)
        .lineLimit(1)
        .padding(.leading, text).padding(.trailing, CommitsListView.trailing).padding(.bottom, empty ? 0 : 4)
        .frame(maxWidth: .infinity, minHeight: empty ? short : tall, alignment: .bottomLeading)
        .background(alignment: .leading) { rail.part(.above) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([heading.trunk, tags.isEmpty ? nil : "Tag " + tags].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isHeader)
        .accessibilityHidden(empty)
        .accessibilityIdentifier("commits-heading-" + (heading.trunk ?? tags))
    }
}

/// Branches and tags as plain words behind their glyph: "main, origin/main", "v1.4.0".
struct CommitRefWords: View {
    let refs: [GitRef]

    var body: some View {
        let tags = refs.filter { $0.kind == .tag }, branches = refs.filter { $0.kind != .tag }
        HStack(spacing: 8) {
            if !branches.isEmpty { words("arrow.triangle.branch", branches) }
            if !tags.isEmpty { words("tag", tags) }
        }
        .foregroundStyle(.secondary)
        .lineLimit(1)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(refs.map(\.name).joined(separator: ", "))
    }

    private func words(_ symbol: String, _ refs: [GitRef]) -> some View {
        HStack(spacing: 4) {
            Image(systemName: symbol).font(.caption2)
            Text(verbatim: refs.map(\.name).joined(separator: ", ")).truncationMode(.tail)
        }
    }
}
