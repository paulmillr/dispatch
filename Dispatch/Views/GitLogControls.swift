import DispatchCore
import AppKit
import SwiftUI

// Over the history: its search, its filter, and what stands in its place while there is none.

// MARK: Search

/// The footer's search on Commits: the git data layer runs it as `--grep` and `--author` on the tab's host, so what is
/// typed applies after a 300 ms pause rather than on every key. Opened from the search glyph it takes the keyboard;
/// empty and left, it folds back (`fold`).
struct GitCommitsFilterField: View {
    @Bindable var session: FilesSession
    var focusOnAppear = false
    var fold: () -> Void = {}
    @Environment(\.appTypography) private var typography
    /// What is typed, as typed; nil shows the session's filter. Applying it trims it into `logFilter` and leaves the
    /// draft alone, so a space typed before the next word stays in the field.
    @State private var draft: String?
    @FocusState private var fieldFocused: Bool

    var body: some View {
        let palette = Chrome.content
        let text = Binding(get: { draft ?? session.logFilter }, set: { draft = $0 })
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(typography.symbol(.caption))
            TextField("Search commits", text: text, prompt: Text("Search commits").foregroundStyle(palette.detail))
                .textFieldStyle(.plain)
                .foregroundStyle(palette.ink)
                .focused($fieldFocused)
                .onSubmit {
                    finish(text.wrappedValue)
                    session.focusRequest = System.uuid()
                }
                .onExitCommand {
                    finish("")
                    session.focusRequest = System.uuid()
                }
                .onKeyPress(.downArrow) {
                    session.focusRequest = System.uuid()
                    return .handled
                }
                .accessibilityIdentifier("git-commits-filter")
            if !text.wrappedValue.isEmpty {
                Button { finish("") } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain)
                    .help("Clear the search · esc")
                    .accessibilityIdentifier("git-commits-filter-clear")
            }
        }
        .modifier(FilesSearchWell(minimum: 110))
        .help("Search messages and authors · ⌘F")
        .task(id: draft) {
            // A key typed within the pause cancels this task and starts the next.
            guard GitCommitsFilter.applied(draft, filter: session.logFilter) != nil else { return }
            do { try await System.sleep(for: .milliseconds(300), "git.log-filter") } catch { return }
            if let value = GitCommitsFilter.applied(draft, filter: session.logFilter) { apply(value) }
        }
        .onChange(of: fieldFocused) { _, focused in
            settle()
            if !focused, text.wrappedValue.isEmpty { fold() }
        }
        .onChange(of: session.logFilter) { _, filter in
            settle()
            if filter.isEmpty, !fieldFocused, draft?.isEmpty ?? true { fold() }
        }
        .onChange(of: session.findRequest) { _, _ in fieldFocused = true }
        // Mounted by a click on the glyph or ⌘F: the keyboard comes once the field is in the window.
        .onAppear { if focusOnAppear { DispatchQueue.main.async { fieldFocused = true } } }
    }

    /// ⏎, esc and the clear button: `value` applies now and the field shows the filter again.
    private func finish(_ value: String) {
        if let value = GitCommitsFilter.applied(value, filter: session.logFilter) { apply(value) }
        draft = nil
    }

    /// The field left with nothing pending: the draft gives way to the filter it equals.
    private func settle() {
        if GitCommitsFilter.settled(draft, filter: session.logFilter, editing: fieldFocused) { draft = nil }
    }

    private func apply(_ value: String) {
        session.logFilter = value
        // Another query starts again from one page.
        session.logWanted = GitLink.page
    }
}

/// The filter field's rule, apart from the view so the fast tests read it.
enum GitCommitsFilter {
    /// What a draft applies as the filter: its trimmed text, nil when that is the filter already.
    static func applied(_ draft: String?, filter: String) -> String? {
        guard let draft else { return nil }
        let value = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        return value == filter ? nil : value
    }

    /// Whether the draft can go: the field is not being edited and the draft says what the filter does. While it is
    /// edited the draft stays as typed, a trailing space included.
    static func settled(_ draft: String?, filter: String, editing: Bool) -> Bool {
        draft != nil && !editing && applied(draft, filter: filter) == nil
    }
}

// MARK: Filter

extension FilesSession {
    /// The uncommitted row's files: over the checked-out branch's history or every branch's, not over another
    /// branch's or the tagged commits alone, which HEAD's changes do not follow.
    var logUncommitted: Int { logRef == nil && !logTagged ? (status?.changedFiles ?? 0) : 0 }
}

/// What the filter shows and offers, apart from the views so the fast tests read it.
@MainActor enum GitLogFilterText {
    /// The filter's name: "This branch", "All branches", "feature/login", with "Tags · " before it.
    static func title(_ session: FilesSession, short: Bool) -> String {
        let shown: String
        if session.logScope == .all { shown = short ? "All" : "All branches" }
        else if let ref = session.logRef { shown = name(ref) }
        else { shown = short ? "Branch" : "This branch" }
        return session.logTagged ? (short ? "Tags" : "Tags · " + shown) : shown
    }

    /// A ref's name as its chip shows it: `feature/login`, `origin/main`, `v1.2`.
    static func name(_ refname: String) -> String {
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] where refname.hasPrefix(prefix) {
            return String(refname.dropFirst(prefix.count))
        }
        return refname
    }

    /// The branches the filter offers besides the checked-out one: local, then remote (without a remote's `HEAD`),
    /// each in git's order (by name).
    static func branches(_ refs: [GitRefRecord]) -> (local: [GitRefRecord], remote: [GitRefRecord]) {
        let local = refs.filter { $0.refname.hasPrefix("refs/heads/") && !$0.head }
        let remote = refs.filter { $0.refname.hasPrefix("refs/remotes/") && $0.ref != nil }
        return (local, remote)
    }

    /// The checked-out branch's name; nil with HEAD detached.
    static func current(_ refs: [GitRefRecord]) -> String? {
        refs.first { $0.head && $0.refname.hasPrefix("refs/heads/") }.map { name($0.refname) }
    }

    static func empty(search: String, tagged: Bool) -> String {
        let commits = tagged ? "tagged commits" : "commits"
        return search.isEmpty ? (tagged ? "No tagged commits" : "No commits yet") : "No \(commits) match “\(search)”"
    }
}

/// The Commits filter's menu, behind the footer's button: the checked-out branch, all
/// branches, or another branch, local or remote, shown read-only (nothing is checked out); and only tagged commits,
/// with any of them.
struct GitLogFilterMenu: View {
    let session: FilesSession

    private enum Choice: Hashable { case head, all, ref(String) }

    var body: some View {
        let branches = GitLogFilterText.branches(session.gitRefs)
        let choice = Binding<Choice>(get: {
            session.logScope == .all ? .all : session.logRef.map(Choice.ref) ?? .head
        }, set: { choice in
            switch choice {
            case .head: session.showLog(scope: .branch)
            case .all: session.showLog(scope: .all)
            case .ref(let ref): session.showLog(scope: .branch, ref: ref)
            }
        })
        Picker("Show", selection: choice) {
            Text(verbatim: GitLogFilterText.current(session.gitRefs).map { "Current branch · \($0)" } ?? "Current commit")
                .tag(Choice.head)
            Text("All branches").tag(Choice.all)
        }
        .pickerStyle(.inline)
        if !branches.local.isEmpty {
            Menu("Branch") { refs(branches.local, choice: choice) }
        }
        if !branches.remote.isEmpty {
            Menu("Remote branch") { refs(branches.remote, choice: choice) }
        }
        Divider()
        Toggle("Only tagged commits", isOn: Binding(get: { session.logTagged }, set: { tagged in
            session.showLog(scope: session.logScope, ref: session.logRef, tagged: tagged)
        }))
        if session.logFiltered {
            Divider()
            Button("Show This Branch’s Commits") { session.showLog(scope: .branch, ref: nil, tagged: false) }
        }
    }

    private func refs(_ records: [GitRefRecord], choice: Binding<Choice>) -> some View {
        Picker("Branch", selection: choice) {
            ForEach(records, id: \.refname) { record in
                Text(verbatim: GitLogFilterText.name(record.refname)).tag(Choice.ref(record.refname))
            }
        }
        .pickerStyle(.inline)
        .labelsHidden()
    }
}

/// The footer's filter button on Commits: the filter's menu, its glyph alone over the checked-out branch's whole history;
/// over anything else lit, with what shows by name.
struct GitLogFilterButton: View {
    let session: FilesSession
    var short = false
    @Environment(\.appTypography) private var typography
    @State private var hovering = false

    var body: some View {
        let palette = Chrome.content, on = session.logFiltered
        let fill = on ? palette.ink.opacity(0.06) : hovering ? palette.hover : .clear
        Menu {
            GitLogFilterMenu(session: session)
        } label: {
            // One text: a menu's label otherwise leads with its image and takes the ink.
            (Text(Image(systemName: on ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle"))
                .font(typography.symbol(.body))
                + Text(verbatim: on ? " " + GitLogFilterText.title(session, short: short) : "").font(typography.font(.caption)))
                .foregroundStyle(on ? palette.accent : palette.muted)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .padding(.horizontal, on ? 6 : 0)
        .frame(minWidth: typography.expanded(22), minHeight: typography.expanded(22))
        .glassChipBackground(fill)
        .contentShape(Rectangle())
        .onHover { hovering = $0 }
        .help(on ? "Filtered: \(GitLogFilterText.title(session, short: false)) · branches and tags"
                 : "Filter: another branch, all branches, only tagged commits")
        .accessibilityLabel("Filter commits")
        .accessibilityValue(GitLogFilterText.title(session, short: false))
        .accessibilityIdentifier("git-log-filter")
    }
}

// MARK: In the history's place

/// Why the log has no rows: it loads, could not be read, or holds nothing the filter keeps.
struct GitLogNote: View {
    let session: FilesSession
    let empty: Bool

    var body: some View {
        if session.log == nil, let error = session.logError {
            GitFailureNote(title: "The log could not be read", message: error, identifier: "git-commits-error",
                           retry: { TerminalRuntime.shared.files.refresh(session.id) })
        } else if session.log == nil {
            GitCentredNote(text: "Loading the log…", identifier: "git-commits-loading")
        } else if empty {
            GitCentredNote(text: GitLogFilterText.empty(search: session.logFilter, tagged: session.logTagged),
                           identifier: "git-commits-empty")
        }
    }
}
