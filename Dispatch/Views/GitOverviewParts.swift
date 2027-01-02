import DispatchCore
import AppKit
import SwiftUI

// The parts of Commits (`GitCommitsView`): it opens on a commit's
// message and its files by folder, a bar for how much each changed, in a history whose dots say how large each commit is, and show a file's code only once it is chosen.

/// An overview design's tab: why there is nothing to show, else `content`; picks what it opens on.
struct GitOverview<Content: View>: View {
    @Bindable var session: FilesSession
    let focused: Bool
    var focus: FocusState<Bool>.Binding
    @ViewBuilder let content: Content

    private var ready: Bool { session.log != nil && (session.status != nil || session.statusError != nil) }

    var body: some View {
        Group {
            if session.gitResolving {
                GitDelayedSpinner().accessibilityIdentifier("git-commits-resolving")
            } else if let reason = session.gitUnavailable {
                GitFailureNote(title: "Git can’t run here", message: reason, identifier: "git-unavailable",
                               retry: { TerminalRuntime.shared.files.refresh(session.id) })
            } else {
                content
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .gitCopyShortcut(active: focus.wrappedValue) { GitOverviewText.hash(session.selectedCommit) }
        .onAppear {
            session.pickOverview()
            if focused { focus.take() }
        }
        .onDisappear { session.sizesWanted = [] }
        .onChange(of: ready) { _, ready in if ready { session.pickOverview() } }
        .onChange(of: session.focusRequest) { _, _ in if focused { focus.take() } }
        .onChange(of: session.gitResolving) { _, resolving in if !resolving, focused { focus.take() } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commits")
    }
}

extension FocusState<Bool>.Binding {
    /// The keyboard, once what has it is in the window: the designs lay their lists out after they appear.
    @MainActor func take() {
        let binding = self
        DispatchQueue.main.async { binding.wrappedValue = true }
    }
}

enum GitOverviewText {
    static let uncommitted = "Not committed"

    /// A commit's hash to copy; the uncommitted changes have none.
    static func hash(_ id: String?) -> String? { id == FilesSession.uncommitted ? nil : id }

    /// "12 files, 144 added, 40 removed": what a commit's dot stands for, for VoiceOver.
    static func size(_ size: GitCommitSize?) -> String {
        guard let size else { return "" }
        return "\(GitCommitsText.files(size.files)), \(FilesFormatting.count(size.additions)) added, \(FilesFormatting.count(size.deletions)) removed"
    }

    /// A history row as VoiceOver reads it: its title, its size, its author and its age.
    @MainActor static func spoken(_ name: String, _ size: GitCommitSize?, _ commit: GitCommit?, release: Bool = false, refs: [GitRef] = []) -> String {
        let age = commit.map { GitCommitsText.ago($0.date, at: System.date()) } ?? ""
        return ([release ? "Release " + name : name, self.size(size), commit?.author ?? "", age] + refs.map(\.name)).filter { !$0.isEmpty }.joined(separator: ", ")
    }

    static func identifier(_ commit: GitCommit?) -> String { commit.map { "git-commit-\($0.short)" } ?? "git-commits-uncommitted" }

    static func size(_ file: GitChange) -> String {
        if file.binary { return GitChangesText.binary(old: file.oldSize, new: file.newSize, kind: file.kind) }
        guard let additions = file.additions, let deletions = file.deletions else { return "" }
        return "\(FilesFormatting.count(additions)) added, \(FilesFormatting.count(deletions)) removed"
    }

    /// A path's folders, whole ones given up from its start: "Dispatch/Files", "…/Files", "…".
    static func shortened(_ folder: String) -> [String] {
        let parts = folder.split(separator: "/").map(String.init)
        guard !parts.isEmpty else { return [""] }
        return parts.indices.map { ($0 > 0 ? "…/" : "") + parts[$0...].joined(separator: "/") + "/" } + ["…/"]
    }
}

// MARK: Sizes

/// The two colours of a size, in a file's bar and a commit's dot.
@MainActor enum GitSizeColor {
    static var added: Color { GitChangeBadge.color(.added) }
    static var removed: Color { GitChangeBadge.color(.deleted) }
}

/// A file's lines added and removed as one bar, green then red, ending at the list's edge: its length by their square
/// root, full from 200 lines on, so a length means the same in every commit.
struct GitSizeBar: View {
    let additions: Int
    let deletions: Int
    @Environment(\.appTypography) private var typography

    static func width(_ typography: AppTypography) -> CGFloat { typography.expanded(32).rounded() }

    static func length(_ lines: Int, width: CGFloat) -> CGFloat {
        lines <= 0 ? 0 : max(3, width * GitCommitSize.bar(lines))
    }

    var body: some View {
        let width = Self.width(typography), lines = additions + deletions
        let length = Self.length(lines, width: width)
        HStack(spacing: 0) {
            Rectangle().fill(GitSizeColor.added).frame(width: length * CGFloat(additions) / CGFloat(max(1, lines)))
            Rectangle().fill(GitSizeColor.removed).frame(width: length * CGFloat(deletions) / CGFloat(max(1, lines)))
        }
        .frame(height: 6)
        .clipShape(RoundedRectangle(cornerRadius: 1.5))
        .frame(width: width, alignment: .trailing)
        .accessibilityHidden(true)
    }
}

extension View {
    /// A history row: the loader reads its commit's size while it is in sight, and more of the log near its end.
    func gitHistoryRow(_ session: FilesSession, _ row: GitHistoryRow) -> some View {
        onAppear {
            guard case .commit(let commit, _, _, _) = row else { return }
            if session.commitSizes[commit.hash] == nil { session.sizesWanted.insert(commit.hash) }
            guard let log = session.log, !log.exhausted, session.logWanted <= log.commits.count,
                  log.commits.suffix(20).contains(where: { $0.hash == commit.hash }) else { return }
            session.logWanted += GitLink.page
        }
        .onDisappear { if case .commit(let commit, _, _, _) = row { session.sizesWanted.remove(commit.hash) } }
    }
}

// MARK: The place

/// "api ⑂ feature/login ↑2 ↓1": the repository, its branch and how far it is from its upstream.
struct GitPlace: View {
    let session: FilesSession
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.content
        let name = session.git.repository.map { FilesPath.name($0.root) } ?? ""
        let status = session.git.repository == nil ? nil : session.status
        HStack(spacing: 6) {
            Text(verbatim: name).foregroundStyle(palette.secondary).layoutPriority(1)
            if let status {
                Image(systemName: "arrow.triangle.branch").font(typography.symbol(.caption)).foregroundStyle(palette.faint)
                Text(verbatim: GitChangesText.branch(status)).foregroundStyle(palette.muted).truncationMode(.middle)
                if status.ahead > 0 { Text(verbatim: "↑\(status.ahead)").foregroundStyle(palette.green).padding(.leading, 4).fixedSize() }
                if status.behind > 0 { Text(verbatim: "↓\(status.behind)").foregroundStyle(palette.warning).fixedSize() }
            }
        }
        .font(typography, .label)
        .lineLimit(1)
        .help(session.git.repository?.root ?? "")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Self.spoken(name: name, status: status))
        .accessibilityIdentifier("files-location")
    }

    /// "api · main · 2 ahead of origin/main", as VoiceOver reads it.
    static func spoken(name: String, status: GitStatus?) -> String {
        ([name] + (status.map { [branchHelp($0)] } ?? [])).joined(separator: " · ")
    }

    static func branchHelp(_ status: GitStatus) -> String {
        var parts = [GitChangesText.branch(status)]
        if let upstream = status.upstream {
            let moves = [status.ahead > 0 ? "\(status.ahead) ahead" : nil, status.behind > 0 ? "\(status.behind) behind" : nil]
                .compactMap { $0 }
            parts.append(moves.isEmpty ? "up to date with \(upstream)" : moves.joined(separator: ", ") + " of \(upstream)")
        }
        return parts.joined(separator: " · ")
    }
}

/// A commit's age, moving on by the minute with nothing reloaded; "now" for what is not committed.
struct GitAge: View {
    let date: Date?

    var body: some View {
        if let date {
            TimelineView(.periodic(from: .now, by: 60)) { _ in Text(verbatim: FilesFormatting.age(date, at: System.date())) }
        } else {
            Text("now")
        }
    }
}

// MARK: The line

/// A commit's place on the history's line and its size in one mark: its width by the square root of the lines it changed,
/// widest from 10,000 on, cut like a pie into what it added and, from the top clockwise, what it removed. A ring for what
/// is not committed. Until its size is read, which its row in sight asks for, a small dot in its line's colour.
struct GitHistoryDot: View {
    let size: GitCommitSize?
    let uncommitted: Bool
    let trunk: Bool
    @Environment(\.appTypography) private var typography

    /// The branch's line is green, main's slate.
    static func color(trunk: Bool) -> Color { trunk ? Chrome.content.graphMerged : Chrome.content.graphCurrent }

    /// The widest dot, for which the history keeps room.
    static func widest(_ typography: AppTypography) -> CGFloat { typography.expanded(12).rounded() }

    static func side(_ size: GitCommitSize?, uncommitted: Bool, _ typography: AppTypography) -> CGFloat {
        let share = size?.share ?? 0
        // A ring's middle is empty: a little wider it weighs as much as a dot.
        return min(widest(typography), typography.expanded(6.25 + 5.75 * share) + (uncommitted ? 2.5 : 0))
    }

    var body: some View {
        let side = Self.side(size, uncommitted: uncommitted, typography)
        Group {
            if uncommitted { mark.mask { Circle().strokeBorder(lineWidth: 2.5) } } else { mark }
        }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }

    @ViewBuilder private var mark: some View {
        if let size, size.lines > 0 {
            GitSizePie(size: size, added: GitSizeColor.added, removed: GitSizeColor.removed)
        } else {
            Circle().fill(Self.color(trunk: trunk))
        }
    }
}

/// The graph: the history's commits in lanes (`GitGraph`), laid out again only when they, HEAD or the room change.
@MainActor final class GitHistoryGraph {
    private struct Key: Equatable {
        var stamp: Int
        var head: String?
        var uncommitted: Bool
        var lanes: Int
    }
    private var key: Key?
    private(set) var rows: [String: GitGraph.Row] = [:]
    private(set) var lanes = 1
    private var named: (stamp: Int, font: NSFont, most: CGFloat)?
    private(set) var authors: CGFloat = 0
    /// A commit in the log is signed: every row leaves room for the glyph an open one has after its author.
    private(set) var signed = false

    /// The room the log's authors take, the longest's up to `most`, so that their names stand by the ages.
    func measure(_ session: FilesSession, font: NSFont, most: CGFloat) {
        let commits = session.log?.commits ?? []
        if let named, named.stamp == session.historyStamp, named.font == font, named.most == most { return }
        named = (session.historyStamp, font, most)
        signed = commits.contains { $0.signature != nil }
        authors = Self.width(Set(commits.map(\.author)), font: font, most: most)
    }

    static func width(_ names: Set<String>, font: NSFont, most: CGFloat) -> CGFloat {
        var widest: CGFloat = 0
        for name in names where widest < most {
            widest = max(widest, (TextRendering.visible(name) as NSString).size(withAttributes: [.font: font]).width.rounded(.up) + 2)
        }
        return min(widest, most)
    }

    /// A search's or the tagged commits have no graph: their rows do not follow parent to child.
    func update(_ session: FilesSession, lanes most: Int) {
        let commits = session.history.commits
        guard let log = session.log, log.linked else {
            key = nil
            rows = [:]
            lanes = 1
            return
        }
        // Another branch's history is that branch's: its line runs from its newest commit.
        let head = (log.ref == nil ? GitGraph.head(in: commits, status: session.status, scope: log.scope) : nil)
            ?? (log.scope == .branch ? commits.first?.hash : nil)
        let key = Key(stamp: session.historyStamp, head: head,
                      uncommitted: session.logUncommitted > 0, lanes: most)
        guard key != self.key else { return }
        self.key = key
        let graph = GitGraph.layout(commits, head: key.head, uncommitted: key.uncommitted, maxLanes: most)
        rows = Dictionary(zip(commits.map(\.hash), graph.rows), uniquingKeysWith: { first, _ in first })
        rows[FilesSession.uncommitted] = graph.top
        lanes = max(1, graph.lanes)
    }
}

/// Over a section of the history: main's name where the branch left it, a tag's over the commits it was first to hold.
/// Only some room over a release's own commit, which says its tag itself (`GitCommitTitle`).
struct GitHistoryHeading: View {
    let heading: GitHistory.Heading
    let rail: GitRail
    let text: CGFloat
    @Environment(\.appTypography) private var typography

    var body: some View {
        let tags = heading.tags.joined(separator: ", "), empty = heading.trunk == nil && tags.isEmpty
        HStack(spacing: 5) {
            if let trunk = heading.trunk { Text(verbatim: trunk).padding(.trailing, tags.isEmpty ? 0 : 5) }
            if !tags.isEmpty {
                Image(systemName: "tag").font(typography.symbol(.micro))
                Text(verbatim: tags).truncationMode(.middle)
            }
        }
        .font(typography, .caption)
        .foregroundStyle(Chrome.content.muted)
        .lineLimit(1)
        .padding(.leading, text).padding(.trailing, 12).padding(.bottom, empty ? 0 : 5)
        .frame(maxWidth: .infinity, minHeight: typography.expanded(empty ? 12 : 32), alignment: .bottomLeading)
        .background(alignment: .leading) { rail.part(.above) }
        .help(tags.isEmpty ? "" : "Commits first in \(tags)")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([heading.trunk, tags.isEmpty ? nil : "Tag " + tags].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isHeader)
        .accessibilityHidden(empty)
        .accessibilityIdentifier("git-history-" + (heading.trunk ?? tags))
    }
}

// MARK: The commit's words

/// A history row's title; a release's own commit leads with the tag's glyph, its row the heading of what it released.
@MainActor enum GitCommitTitle {
    static func text(_ name: String, release: Bool) -> Text {
        release ? Text(Image(systemName: "tag")) + Text(verbatim: " " + name) : Text(verbatim: name)
    }
}

/// A commit's message: its first `lines`, and More right after their last words, which shows the rest with Less at its end.
struct GitMessageText: View {
    let text: String
    let lines: Int
    @Environment(\.appTypography) private var typography
    @State private var expanded = false
    /// 0 until the text is laid out; it is cut to this width.
    @State private var width: CGFloat = 0

    private var size: CGFloat { typography.size(offset: -0.5) }

    var body: some View {
        let cut = width > 0 ? Self.cut(text, lines: lines, width: width, size: size) : nil
        prose(cut)
            .font(.system(size: size))
            .lineSpacing(4)
            .foregroundStyle(Chrome.content.secondary)
            // Until it is measured, as many lines as it will have.
            .lineLimit(width > 0 ? nil : lines)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            .environment(\.openURL, OpenURLAction { url in
                guard url == Self.toggle else { return .systemAction }
                expanded.toggle()
                return .handled
            })
            .accessibilityActions { if cut != nil { Button(expanded ? "Less" : Self.more) { expanded.toggle() } } }
            .accessibilityIdentifier("git-commit-body")
    }

    private func prose(_ cut: String?) -> Text {
        guard let cut else { return Text(verbatim: text) }
        var word = AttributedString(expanded ? "Less" : Self.more)
        word.link = Self.toggle
        word.foregroundColor = Chrome.content.ink
        word.font = .system(size: size, weight: .medium)
        return Text(AttributedString(expanded ? text + " " : cut + "… ") + word)
    }

    static let more = "More"
    private static let toggle = URL(string: "dispatch-commit-message:toggle")!

    static func cut(_ text: String, lines: Int, width: CGFloat, size: CGFloat) -> String? {
        GitMessage.cut(text, lines: lines, width: width, font: NSFont.systemFont(ofSize: size), more: more,
                       moreFont: NSFont.systemFont(ofSize: size, weight: .medium))
    }
}

/// Who wrote the commit and when, its signature and its refs; the hash with its copy button leads. What is not committed
/// says what its list leaves out instead.
struct GitOverviewMeta: View {
    let session: FilesSession
    let id: String
    let commit: GitCommit?
    /// How the rows say authors: with the name the open one says its hash and signature too, and with nothing the line here
    /// has the name.
    var authors = GitAuthorColumn.Style.hidden
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.content
        Group {
            if id == FilesSession.uncommitted {
                if let status = session.status, status.truncated || !status.unscanned.isEmpty {
                    Text(verbatim: [status.truncated ? GitChangesText.truncated(status) : nil,
                                    status.unscanned.isEmpty ? nil : status.unscanned.joined(separator: ", ") + " not scanned"]
                        .compactMap { $0 }.joined(separator: " · "))
                        .foregroundStyle(palette.warning)
                }
            } else if let commit {
                line(commit)
            }
        }
        .font(typography, .body)
        .foregroundStyle(palette.muted)
        .lineLimit(1)
    }

    private func line(_ commit: GitCommit) -> some View {
        HStack(spacing: 8) {
            if authors != .name { GitHashButton(commit: commit, glass: .inset) }
            if authors == .hidden {
                GitCommitInfoButton(session: session, commit: commit, subject: .author, glass: .inset) {
                    Text(verbatim: TextRendering.visible(commit.author))
                }
            }
            if authors != .name, let kind = commit.signature { GitSignatureBadge(kind: kind, check: session.signatureChecks[commit.hash]) }
            if !commit.refs.isEmpty {
                if authors != .name, commit.signature != nil { Text("·").foregroundStyle(Chrome.content.faint) }
                // Cut first where the line is too long.
                GitRefWords(refs: commit.refs).layoutPriority(-1)
            }
        }
    }

}

/// A commit's short hash; a click copies the whole one.
struct GitHashButton: View {
    let commit: GitCommit
    var glass = GitEndGlass.Place.row
    @Environment(\.appTypography) private var typography
    @State private var copied = false

    var body: some View {
        Button {
            GitPasteboard.copy(commit.hash)
            copied = true
            Task { @MainActor in
                try? await System.sleep(for: .seconds(1.5), "git.copied-hash")
                copied = false
            }
        } label: {
            Label(commit: commit, copied: copied).contentShape(Rectangle()).modifier(GitEndGlass(place: glass))
        }
        .buttonStyle(.plain)
        .fixedSize()
        .help("Copy \(commit.hash) · ⌘C")
        .accessibilityLabel(commit.short)
        .accessibilityIdentifier("git-commit-hash")
    }

    struct Label: View {
        let commit: GitCommit
        var copied = false
        @Environment(\.appTypography) private var typography

        var body: some View {
            HStack(spacing: 5) {
                Text(verbatim: commit.short)
                Image(systemName: copied ? "checkmark" : "doc.on.doc").font(typography.symbol(.caption))
            }
        }
    }
}

/// An open commit's button: a glass capsule (a flat one without Liquid Glass) around its words.
struct GitEndGlass: ViewModifier {
    enum Place {
        /// At the row's end, around words that stay where the row had them.
        case row
        /// In a line of its own, the capsule's edge where the line starts.
        case inset
    }
    let place: Place
    /// How far the capsule reaches past the words.
    static let width: CGFloat = 9, height: CGFloat = 4

    func body(content: Content) -> some View {
        content
            .foregroundStyle(Chrome.content.secondary)
            .padding(.horizontal, Self.width).padding(.vertical, Self.height)
            .liquidGlass(in: Capsule(), fallback: Chrome.content.ink.opacity(0.06), interactive: true)
            .glassHover(Capsule())
            .contentShape(Capsule())
            .padding(.horizontal, place == .row ? -Self.width : 0).padding(.vertical, place == .row ? -Self.height : 0)
    }
}

/// The open commit's author or age, as the other rows have them; a click says who made it, or when, in full.
struct GitCommitInfoButton<Label: View>: View {
    let session: FilesSession
    let commit: GitCommit
    let subject: GitCommitInfo.Subject
    var glass = GitEndGlass.Place.row
    /// The signature has a button of its own beside it.
    var apart = false
    @ViewBuilder let label: Label
    @State private var shown = false

    var body: some View {
        Button { shown.toggle() } label: {
            label.modifier(GitEndGlass(place: glass))
        }
        .buttonStyle(.plain)
        .popover(isPresented: $shown, arrowEdge: .bottom) { GitCommitInfo(session: session, commit: commit, subject: subject, apart: apart) }
        .accessibilityLabel(spoken.label)
        .accessibilityHint(spoken.hint)
        .accessibilityIdentifier("git-commit-\(subject.rawValue)-info")
    }

    private var spoken: (label: String, hint: String) {
        switch subject {
        case .author: (commit.author, "Shows who made the commit")
        case .date: (GitCommitsText.ago(commit.date, at: System.date()), "Shows when the commit was made")
        case .signature: (GitSignatureText.short(session.signatureChecks[commit.hash]), "Shows the commit's signature")
        }
    }
}

/// What an open commit's buttons open: who made it, when, or what its signature says.
struct GitCommitInfo: View {
    enum Subject: String { case author, date, signature }
    let session: FilesSession
    let commit: GitCommit
    let subject: Subject
    var apart = false
    @Environment(\.chatTheme) private var theme

    var body: some View {
        // A date's lines set the width: how long they are goes by the day, the clock's format, the language and the text size.
        FileInfoPanel(width: subject == .date ? nil : 340) {
            switch subject {
            case .author: people(commit)
            case .date: times(commit)
            case .signature: signature(commit)
            }
        }
    }

    /// The author, who committed it where that was someone else, and what its signature says of them.
    @ViewBuilder private func people(_ commit: GitCommit) -> some View {
        person(commit.author, commit.email, identifier: "git-commit-info-email")
        if let committer = commit.distinctCommitter, committer.name != commit.author || committer.email != commit.email {
            FileInfoRule()
            Text("Committed by")
            person(committer.name, committer.email, identifier: "git-commit-info-committer-email")
        }
        if !apart, commit.signature != nil {
            FileInfoRule()
            signature(commit)
        }
    }

    @ViewBuilder private func signature(_ commit: GitCommit) -> some View {
        if let kind = commit.signature {
            let check = session.signatureChecks[commit.hash]
            GitSignatureBadge(kind: kind, check: check)
            Text(verbatim: TextRendering.visible(GitSignatureText.detail(check, kind: kind))).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder private func person(_ name: String, _ email: String, identifier: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(verbatim: TextRendering.visible(name)).foregroundStyle(theme.ink)
            if !email.isEmpty { Text(verbatim: TextRendering.visible(email)).accessibilityIdentifier(identifier) }
        }
        .fixedSize(horizontal: false, vertical: true)
        .textSelection(.enabled)
    }

    /// When it was written, and committed where that was later, a line each in this Mac's time.
    private func times(_ commit: GitCommit) -> some View {
        VStack(alignment: .leading, spacing: 10) { ForEach(GitWhen.events(commit)) { GitCommitTime(event: $0).frame(maxWidth: .infinity) } }
            .fixedSize(horizontal: true, vertical: false)
    }
}

/// "Committed  Today at 10:28  4 hours ago".
private struct GitCommitTime: View {
    let event: GitWhen.Event
    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography

    var body: some View {
        let words = GitWhen.words(event.date, now: System.date()), age = GitCommitsText.ago(event.date, at: System.date()), theirs = GitWhen.author(event)
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(verbatim: event.title).frame(width: typography.expanded(68), alignment: .leading)
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: words).foregroundStyle(theme.ink)
                if let theirs { Text(verbatim: theirs).font(typography, .caption) }
            }
            Spacer(minLength: 8)
            Text(verbatim: age)
        }
        .lineLimit(1)
        .textSelection(.enabled)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([event.title, words, age, theirs].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isStaticText)
        .accessibilityIdentifier("git-commit-info-\(event.kind.rawValue)")
    }
}

/// Branches and tags as plain words behind their glyph: "main, origin/main", "0.1.8".
struct GitRefWords: View {
    let refs: [GitRef]
    @Environment(\.appTypography) private var typography

    var body: some View {
        let tags = refs.filter { $0.kind == .tag }, branches = refs.filter { $0.kind != .tag }
        HStack(spacing: 8) {
            if !branches.isEmpty { words("arrow.triangle.branch", branches) }
            if !tags.isEmpty { words("tag", tags) }
        }
        .foregroundStyle(Chrome.content.muted)
        .lineLimit(1)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(refs.map(\.name).joined(separator: ", "))
        .accessibilityIdentifier("git-commit-refs")
    }

    private func words(_ symbol: String, _ refs: [GitRef]) -> some View {
        HStack(spacing: 4) {
            Image(systemName: symbol).font(typography.symbol(.micro))
            Text(verbatim: TextRendering.visible(refs.map(\.name).joined(separator: ", "))).truncationMode(.tail)
        }
    }
}

// MARK: Files

/// A commit's files: the largest ones of a large commit (`GitFilePreview`), each with its folder after its name, until the total
/// over them is clicked; else all of them under their folders. The one chosen stays marked while its code shows, beside the list (`room`) or over it.
struct GitOverviewFiles: View {
    @Bindable var session: FilesSession
    let id: String
    /// The edge everything in the list starts at, which is that of the words over it.
    var leading: CGFloat = 0
    var trailing: CGFloat = 16
    /// The height in sight, where the diff shows beside the list (`GitOverviewCode`): a list taller than it scrolls by
    /// itself, so that it can stay beside a long one.
    var room: CGFloat?
    /// The columns the files can fill while none of them is open, `gap` apart, and the width of one.
    var columns = 1
    var column: CGFloat = 0
    static let gap: CGFloat = 28
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.content
        if let files = session.overviewFiles {
            let previews = GitFilePreview.applies(files.count) && !session.listsAllFiles
            let shown = previews ? [] : GitFolder.folders(files)
            let filled = columns > 1 && session.openedFile == nil ? GitFolder.columns(shown, count: columns) : []
            if previews, room == nil || session.openedFile == nil || height(previewed(files).count) <= room ?? 0 {
                preview(files)
            } else if filled.count > 1 {
                sheet(files, shown, filled)
            } else if let room, session.openedFile != nil, previews || height(shown) > room {
                ScrollViewReader { proxy in
                    ScrollView(.vertical) { if previews { preview(files) } else { list(files, shown) } }
                        .frame(height: room)
                        .onChange(of: session.fileCursor) { _, file in if let file { proxy.scrollTo("file:" + file) } }
                        // One opened from the columns may stand far down the list.
                        .onAppear {
                            guard let file = session.openedFile else { return }
                            DispatchQueue.main.async { proxy.scrollTo("file:" + file, anchor: .center) }
                        }
                }
            } else {
                list(files, shown).frame(width: columns > 1 && session.openedFile == nil ? column : nil)
            }
        } else if let error = session.showsUncommitted ? session.statusError : session.commitDetailError {
            HStack(spacing: 10) {
                Text(verbatim: error).foregroundStyle(palette.warning).lineLimit(2).textSelection(.enabled)
                    .accessibilityIdentifier("git-commit-files-error")
                Button("Try again") { TerminalRuntime.shared.files.refresh(session.id) }
                    .buttonStyle(FilePreviewButtonStyle())
                    .accessibilityIdentifier("git-commit-files-retry")
                Spacer(minLength: 0)
            }
            .font(typography, .body)
            .padding(.leading, leading).padding(.trailing, trailing).padding(.vertical, 6)
        } else {
            Text("Loading files…")
                .font(typography, .body)
                .foregroundStyle(palette.detail)
                .padding(.leading, leading)
                .frame(maxWidth: .infinity, minHeight: GitOverviewFileRow.height(typography), alignment: .leading)
                // About the room the files will take, so that the history under them moves little.
                .frame(minHeight: expected, alignment: .top)
                .accessibilityIdentifier("git-commit-files-loading")
        }
    }

    /// What the list will take by the commit's size, with a folder or two and its total.
    private var expected: CGFloat {
        guard let size = session.size(of: id) else { return 0 }
        let previews = GitFilePreview.applies(size.files), across = previews ? min(columns, 2) : columns
        let rows = ((previews ? count : size.files) + across - 1) / across
        return CGFloat(rows + 2) * GitOverviewFileRow.height(typography)
    }

    /// The files a preview shows, and those with the one the keyboard or the code is on.
    private var count: Int { columns > 1 ? GitFilePreview.wide : GitFilePreview.narrow }
    private func previewed(_ files: [GitChange]) -> ArraySlice<GitChange> {
        let order = GitFilePreview.order(files), at = (session.openedFile ?? session.fileCursor).flatMap { id in order.firstIndex { $0.id == id } }
        return order.prefix(GitFilePreview.shown(count, reaching: at))
    }

    /// The largest files, in two columns where there is room and no code beside them.
    private func preview(_ files: [GitChange]) -> some View {
        let shown = Array(previewed(files)), across = columns > 1 && session.openedFile == nil ? 2 : 1, half = (shown.count + across - 1) / across
        return VStack(alignment: .leading, spacing: 0) {
            total(files, hidden: files.count - min(count, shown.count))
            HStack(alignment: .top, spacing: Self.gap) {
                ForEach(0..<across, id: \.self) { place in
                    VStack(spacing: 0) {
                        ForEach(shown[(place * half)..<min(shown.count, (place + 1) * half)]) { row($0, folder: FilesPath.parent($0.path) ?? "", after: true, plain: true) }
                    }
                    .frame(maxWidth: .infinity, alignment: .top)
                }
            }
        }
        // Wider than a folder's column: a row has the folder too.
        .frame(width: across > 1 ? min(column * CGFloat(columns) + Self.gap * CGFloat(columns - 1), 1_040) : nil)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commit-files")
    }

    private func row(_ file: GitChange, folder: String?, after: Bool = false, plain: Bool) -> some View {
        GitOverviewFileRow(session: session, file: file, folder: folder, after: after, opened: session.openedFile == file.id,
                           pointed: session.fileCursor == file.id, plain: plain, leading: leading, trailing: trailing) {
            session.fileCursor = file.id
            session.toggleFile(file)
        }
        .id("file:" + file.id)
    }

    private func height(_ rows: Int) -> CGFloat { CGFloat(rows + 1) * GitOverviewFileRow.height(typography) + typography.expanded(12) }

    /// What the list takes: a row per file, folder and its total, and the room before a file with its own path.
    private func height(_ shown: [GitFolder]) -> CGFloat {
        let rows = shown.reduce(1) { $0 + $1.rows }
        // The total is a row with more room (`GitOverviewFilesTotal`).
        return CGFloat(rows) * GitOverviewFileRow.height(typography) + CGFloat(shown.count) * 6 + typography.expanded(12)
    }

    private func list(_ files: [GitChange], _ shown: [GitFolder]) -> some View {
        // Lazy: a commit of thousands of files builds only the rows in sight.
        LazyVStack(spacing: 0) {
            total(files)
            rows(shown)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commit-files")
    }

    /// The files in columns, the list's total over all of them. A few files are a list, as in a narrow pane.
    private func sheet(_ files: [GitChange], _ shown: [GitFolder], _ filled: [[GitFolder]]) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            total(files)
            HStack(alignment: .top, spacing: Self.gap) {
                ForEach(filled.indices, id: \.self) { place in
                    LazyVStack(spacing: 0) { rows(filled[place], named: true) }.frame(maxWidth: .infinity, alignment: .top)
                }
            }
        }
        .frame(width: max(0, column * CGFloat(filled.count) + Self.gap * CGFloat(filled.count - 1)))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-commit-files")
    }

    private func total(_ files: [GitChange], hidden: Int = 0) -> some View {
        GitOverviewFilesTotal(size: GitCommitSize(files), hidden: hidden, leading: leading, trailing: trailing) { session.listsAllFiles = true }
    }

    /// `named`: every folder has its own row, one of a single file too, and some room over it.
    private func rows(_ shown: [GitFolder], named: Bool = false) -> some View {
        // No folder's icon to stand under.
        let plain = !named && shown.allSatisfy { $0.files.count == 1 }
        return ForEach(shown) { folder in
            // A folder's only file says the folder itself: a label for one row would take as much room.
            let lone = !named && folder.files.count == 1
            // A file with its own path after a folder's files is not one of them.
            if named || lone, let before = shown.firstIndex(of: folder), before > 0, named || shown[before - 1].files.count > 1 {
                Color.clear.frame(height: named ? 10 : 6)
            }
            if !lone { GitFolderRow(path: folder.path, session: session, leading: leading, trailing: trailing) }
            ForEach(folder.files) { file in
                row(file, folder: lone ? folder.path : nil, plain: plain)
            }
        }
    }
}

/// The opened file's diff, as long as it is.
private struct GitOverviewDiff: View {
    let session: FilesSession

    var body: some View {
        if session.showsUncommitted {
            if let status = session.status { GitUncommittedDiff(session: session, status: status) }
        } else {
            GitCommitDiff(session: session)
        }
    }
}

/// The opened file's code: its path, lines and a way to close it over its diff. Beside the list it is as long as it is; in a
/// `panel` over the history it scrolls by itself, and its bar goes on to the commit's next file.
struct GitOverviewCode: View {
    let session: FilesSession
    var panel = false
    @Environment(\.appTypography) private var typography

    var body: some View {
        let palette = Chrome.content, theme = ChatThemeStore.shared.current, border = theme.border, shape = RoundedRectangle(cornerRadius: panel ? 12 : 8)
        if let id = session.openedFile, let file = session.overviewFiles?.first(where: { $0.id == id }) {
            VStack(spacing: 0) {
                HStack(spacing: 8) {
                    ViewThatFits(in: .horizontal) {
                        ForEach(GitOverviewText.shortened(FilesPath.parent(file.path) ?? ""), id: \.self) { path($0, file).fixedSize() }
                        path("", file).truncationMode(.middle)
                    }
                    GitCounts(additions: file.additions, deletions: file.deletions,
                              binary: file.binary ? GitChangesText.binary(old: file.oldSize, new: file.newSize, kind: file.kind) : nil)
                        .fixedSize()
                    Spacer(minLength: 8)
                    if panel { steps }
                    if !file.binary { GitDiffModePicker(mode: Bindable(session).diffMode, glyphs: panel) }
                    button("xmark", "Close", "esc", "git-overview-code-close") { session.closeFile() }
                }
                .font(typography, .body)
                .lineLimit(1)
                .padding(.leading, 12).padding(.trailing, 6)
                .frame(height: typography.expanded(panel ? 38 : 32))
                .background(palette.ink.opacity(0.04))
                border.frame(height: 1)
                if panel {
                    // Another file's starts at its top.
                    ScrollView(.vertical) { GitOverviewDiff(session: session) }.id(id)
                } else {
                    GitOverviewDiff(session: session)
                }
            }
            .background(panel ? theme.terminal : .clear)
            .clipShape(shape)
            .overlay(shape.strokeBorder(border, lineWidth: 1).allowsHitTesting(false))
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("git-overview-code")
        }
    }

    /// "2 of 12" and the way to the files around it.
    @ViewBuilder private var steps: some View {
        let files = session.orderedFiles
        if files.count > 1, let place = files.firstIndex(where: { $0.id == session.openedFile }) {
            Text(verbatim: "\(place + 1) of \(files.count)").foregroundStyle(Chrome.content.muted).monospacedDigit().fixedSize()
                .accessibilityIdentifier("git-overview-code-place")
            HStack(spacing: 0) {
                button("chevron.up", "Previous File", "↑", "git-overview-code-previous") { session.stepFile(-1) }.disabled(place == 0)
                button("chevron.down", "Next File", "↓", "git-overview-code-next") { session.stepFile(1) }.disabled(place == files.count - 1)
            }
        }
    }

    private func button(_ symbol: String, _ name: String, _ key: String, _ identifier: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(typography.symbol(.caption)).foregroundStyle(Chrome.content.muted)
                .frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("\(name) · \(key)")
        .accessibilityLabel(name)
        .accessibilityIdentifier(identifier)
    }

    private func path(_ folder: String, _ file: GitChange) -> Text {
        Text(verbatim: TextRendering.visible(folder)).foregroundStyle(Chrome.content.muted)
            + Text(verbatim: TextRendering.visible(file.name)).foregroundStyle(Chrome.content.ink)
    }
}

/// The list's total, over it and a rule so that it does not read as one more file: how many files the commit has and its exact
/// lines; while some are left out, a click lists them all.
private struct GitOverviewFilesTotal: View {
    let size: GitCommitSize
    let hidden: Int
    let leading: CGFloat
    let trailing: CGFloat
    let more: () -> Void
    @Environment(\.appTypography) private var typography
    @State private var hovering = false

    var body: some View {
        let files = GitCommitsText.files(size.files)
        let text = hidden > 0 ? "Show all \(files)" : files
        let palette = Chrome.content
        let row = HStack(spacing: 6) {
            Text(verbatim: text)
                .fontWeight(hidden > 0 ? .medium : .regular)
                .foregroundStyle(hidden == 0 ? palette.muted : hovering ? palette.ink : palette.secondary)
            if hidden > 0 {
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(hovering ? palette.ink : palette.muted)
            }
            Spacer(minLength: 8)
            GitCounts(additions: size.additions, deletions: size.deletions).font(typography, .body)
        }
        .font(typography, .body)
        .lineLimit(1)
        .frame(height: typography.expanded(30))
        .overlay(alignment: .bottom) { ChatThemeStore.shared.current.border.frame(height: 1) }
        .contentShape(Rectangle())
        .padding(.leading, leading).padding(.trailing, trailing)
        Group {
            if hidden > 0 {
                Button(action: more) { row }.buttonStyle(.plain).onHover { hovering = $0 }
            } else {
                row
            }
        }
        .padding(.bottom, 8)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(text), \(FilesFormatting.count(size.additions)) added, \(FilesFormatting.count(size.deletions)) removed")
        .accessibilityAddTraits(hidden > 0 ? .isButton : [])
        .accessibilityAction(.default) { if hidden > 0 { more() } }
        .accessibilityIdentifier(hidden > 0 ? "git-overview-more-files" : "git-overview-totals")
    }
}

/// A folder over its files: a quiet label on the list's edge, its path cut at its start where it does not fit; the
/// repository's name for its top.
struct GitFolderRow: View {
    let path: String
    let session: FilesSession
    let leading: CGFloat
    let trailing: CGFloat
    @Environment(\.appTypography) private var typography

    var body: some View {
        let name = path.isEmpty ? session.git.repository.map { FilesPath.name($0.root) } ?? "/" : path
        // In the files' columns: Files' folder icon before the names, its name over theirs.
        HStack(spacing: GitOverviewFileRow.step) {
            Group {
                if let icon = FilesSymbols.image("folder", size: typography.expanded(14)) { Image(nsImage: icon) }
            }
            .frame(width: GitOverviewFileRow.mark(typography))
            Text(verbatim: TextRendering.visible(name))
                .font(typography, .body)
                .lineLimit(1)
                .truncationMode(.head)
        }
        .foregroundStyle(Chrome.content.muted)
        .padding(.leading, leading).padding(.trailing, trailing).padding(.bottom, 2)
        .frame(maxWidth: .infinity, minHeight: typography.expanded(26), alignment: .bottomLeading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(TextRendering.visible(name))
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("git-overview-folder-\(path)")
    }
}

/// A file: its name (after its folder where it has no row of its own), its letter unless it is only modified, and its
/// bar; the numbers while the pointer or the keyboard is on it.
struct GitOverviewFileRow: View {
    let session: FilesSession
    let file: GitChange
    let folder: String?
    /// The folder stands after the name, which the preview is read by.
    var after = false
    let opened: Bool
    /// The keyboard is on it.
    let pointed: Bool
    /// Its name starts on the list's edge: nothing in the list has a mark before its name.
    let plain: Bool
    let leading: CGFloat
    let trailing: CGFloat
    let choose: () -> Void
    @Environment(\.appTypography) private var typography
    @State private var hovering = false

    static func height(_ typography: AppTypography) -> CGFloat { typography.expanded(26) }
    /// The list's two columns, a step apart: a folder's icon, then the names.
    static let step: CGFloat = 8
    static func mark(_ typography: AppTypography) -> CGFloat { typography.expanded(16) }

    var body: some View {
        let palette = Chrome.content
        Button(action: choose) {
            HStack(spacing: Self.step) {
                if !plain { Color.clear.frame(width: Self.mark(typography), height: 1) }
                name
                // Most files are modified, which their bar says already: only the other letters show.
                if file.kind != .modified { GitChangeBadge(kind: file.kind, side: typography.expanded(14), plain: true) }
                // Both sides of a file changed again since `git add` are listed.
                if session.showsUncommitted, file.area == .staged {
                    Text("staged").font(typography, .caption).foregroundStyle(palette.muted).fixedSize()
                }
                if after, let folder, !folder.isEmpty {
                    Text(verbatim: TextRendering.visible(folder)).font(typography, .body).foregroundStyle(palette.muted).truncationMode(.head)
                        .layoutPriority(-1)
                }
                Spacer(minLength: 4)
                if hovering || pointed || file.binary {
                    GitCounts(additions: file.additions, deletions: file.deletions,
                              binary: file.binary ? GitChangesText.binary(old: file.oldSize, new: file.newSize, kind: file.kind) : nil)
                        .font(typography, .body)
                        .fixedSize()
                }
                if !file.binary {
                    GitSizeBar(additions: file.additions ?? 0, deletions: file.deletions ?? 0)
                }
            }
            .font(typography, .content)
            .lineLimit(1)
            .padding(.leading, leading).padding(.trailing, trailing)
            .frame(height: Self.height(typography))
            .background {
                // Past the edge its words stand on, as far as the rows' other end.
                RoundedRectangle(cornerRadius: 6)
                    .fill(opened ? palette.accent.opacity(0.22) : pointed || hovering ? palette.ink.opacity(0.07) : .clear)
                    .padding(.leading, leading - 8).padding(.trailing, trailing - 8)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .contextMenu {
            Button("Copy Path") { GitPasteboard.copy(file.path) }
            if opened, let diff { Button("Copy Diff") { GitPasteboard.copy(diff.text) } }
            if session.showsUncommitted, file.kind != .deleted { Button("Show in Files") { session.showInFiles(file) } }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(GitChangeBadge.name(file.kind)), \(file.path), \(GitOverviewText.size(file))")
        .accessibilityAddTraits(opened ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction(.default, choose)
        .accessibilityIdentifier("git-overview-file-\(file.path)")
    }

    private var diff: GitDiff? { session.showsUncommitted ? session.changesDiff?.diff : GitCommitDiff.shown(session)?.diff }

    @ViewBuilder private var name: some View {
        let own = TextRendering.visible(file.path.hasSuffix("/") ? file.name + "/" : file.name)
        if !after, let folder, !folder.isEmpty {
            // Whole folders go from the path's start, never the file's name.
            ViewThatFits(in: .horizontal) {
                ForEach(GitOverviewText.shortened(folder), id: \.self) { path($0, own).fixedSize() }
                path("…/", own).truncationMode(.middle)
            }
        } else {
            path("", own).truncationMode(.middle)
        }
    }

    private func path(_ folder: String, _ name: String) -> Text {
        Text(verbatim: folder).foregroundStyle(Chrome.content.muted) + Text(verbatim: name).foregroundStyle(Chrome.content.ink)
    }
}

extension FilesSession {
    /// An uncommitted file in Files: its folder, with the file picked and previewed.
    func showInFiles(_ file: GitChange) {
        guard let root = git.repository?.root else { return }
        let path = FilesPath.join(root, file.path)
        select(.files)
        pin(FilesPath.parent(path) ?? root, selecting: path)
        showPreview(path, entry: nil)
    }
}

// MARK: Keyboard

/// Commits' keys. ↑↓ step through the commits, or through the picked commit's files once → or ⏎ went into
/// them; ⏎ shows a file's diff and closes it, ← goes back to the commits, esc back a step at a time.
struct GitOverviewKeys: ViewModifier {
    @Bindable var session: FilesSession
    var focus: FocusState<Bool>.Binding
    /// The commit or file moved to, to scroll to.
    let reveal: (String) -> Void
    let revealFile: (String) -> Void

    func body(content: Content) -> some View {
        content
            .focusable()
            .focusEffectDisabled()
            .focused(focus)
            .onKeyPress(.upArrow) { vertical(-1) }
            .onKeyPress(.downArrow) { vertical(1) }
            .onKeyPress(.pageUp) { vertical(-10) }
            .onKeyPress(.pageDown) { vertical(10) }
            .onKeyPress(.home) { vertical(-1_000_000) }
            .onKeyPress(.end) { vertical(1_000_000) }
            .onKeyPress(.rightArrow) { enter() }
            .onKeyPress(.leftArrow) { leave() }
            .onKeyPress(.return) { open() }
            .onKeyPress(.space) { open() }
            .onKeyPress(.escape) { escape() }
    }

    private var cursor: String? { session.fileCursor }
    private var files: [GitChange] { session.orderedFiles }

    private func vertical(_ delta: Int) -> KeyPress.Result { cursor != nil ? move(delta) : step(delta) }

    private func step(_ delta: Int) -> KeyPress.Result {
        guard let next = session.historySelection(after: delta) else { return .handled }
        session.pick(next)
        session.commitAhead = session.historySelection(after: delta)
        reveal(next)
        return .handled
    }

    private func move(_ delta: Int) -> KeyPress.Result {
        guard let next = session.stepFile(delta) else { return .ignored }
        revealFile(next)
        return .handled
    }

    private func enter() -> KeyPress.Result {
        guard cursor == nil else { return open() }
        guard let first = session.openedFile ?? files.first?.id else { return .ignored }
        session.fileCursor = first
        revealFile(first)
        return .handled
    }

    private func open() -> KeyPress.Result {
        guard let cursor else { return enter() }
        guard let file = files.first(where: { $0.id == cursor }) else { return .ignored }
        session.toggleFile(file)
        return .handled
    }

    private func leave() -> KeyPress.Result {
        guard cursor != nil else { return .ignored }
        session.fileCursor = nil
        return .handled
    }

    private func escape() -> KeyPress.Result {
        if session.fileOpened { session.closeFile(); return .handled }
        return leave()
    }
}
