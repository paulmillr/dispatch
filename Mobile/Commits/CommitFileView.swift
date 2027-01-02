import DispatchCore
import SwiftUI
import UIKit

/// A commit's file, opened from its row (read-only), beside the log or in a sheet over it: its diff in the commit (a merge's against its first
/// parent) with old and new line numbers' gutter, tinted rows and the code palette, or (Source, the bottom bar's other
/// half) the whole file as the commit left it with the commit's changes marked. Pinch zooms the code, as the turn's
/// diff viewer does (`CodeFontSize`).
struct CommitFileScreen: View {
    let log: CommitsLog
    let hash: String
    let path: String
    let oldPath: String?
    let queries: CommitsQueries?
    let reading: CommitReading
    @State private var fontSize = CodeFontSize.stored(.standard)
    @State private var pinchBase: Double?

    private var change: GitChange? {
        guard case .loaded(let detail)? = log.detail(hash) else { return nil }
        return detail.files.first { $0.path == path }
    }

    var body: some View {
        let commit = log.commit(hash), source = reading.source && !sourceless
        let text = log.text(commit?.hash ?? hash, path: path, source: source)
        content(text)
            .simultaneousGesture(pinch)
            .modifier(CommitFileSwitch(reading: reading, sourceless: sourceless))
            .modifier(CommitFileChrome(header: CommitFileHeader(path: path, subtitle: subtitle, diff: diffText),
                                       commit: String((commit?.hash ?? hash).prefix(7)), reading: reading))
            .task(id: TaskKey(commit: commit?.hash, source: source)) {
                if log.queries == nil { log.attach(queries) }
                guard let commit else { return await log.open(hash) }
                // Source marks the commit's changes in the file: it reads the diff too.
                await log.read(commit, path: path, oldPath: oldPath, source: false)
                if source { await log.read(commit, path: path, oldPath: oldPath, source: true) }
            }
            .accessibilityIdentifier("commit-file")
    }

    private struct TaskKey: Equatable {
        let commit: String?
        let source: Bool
    }

    private var subtitle: String {
        let folder = (path as NSString).deletingLastPathComponent
        var parts = [folder.isEmpty ? "/" : folder]
        if let change {
            parts.append(change.kind.rawValue)
            let counts = [change.additions.flatMap { $0 > 0 ? "+\($0)" : nil }, change.deletions.flatMap { $0 > 0 ? "−\($0)" : nil }]
                .compactMap { $0 }.joined(separator: " ")
            if !counts.isEmpty { parts.append(counts) }
        }
        return parts.joined(separator: " · ")
    }

    private var diffText: String? {
        if case .diff(let diff)? = log.text(log.commit(hash)?.hash ?? hash, path: path, source: false), !diff.text.isEmpty { diff.text } else { nil }
    }

    /// A file the commit deleted has no source.
    private var sourceless: Bool { change?.kind == .deleted || change?.binary == true }

    @ViewBuilder private func content(_ text: CommitsLog.Text?) -> some View {
        switch text {
        case .diff(let diff)?:
            CommitCodeList(rows: CommitFileRows.diff(diff, path: path), metrics: DiffMetrics(size: fontSize))
        case .source(let whole)?:
            if case .diff(let diff)? = log.text(log.commit(hash)?.hash ?? hash, path: path, source: false) {
                CommitCodeList(rows: CommitFileRows.source(whole, diff: diff, path: path), metrics: DiffMetrics(size: fontSize))
            } else {
                CommitCodeList(rows: CommitFileRows.plain(whole, path: path), metrics: DiffMetrics(size: fontSize))
            }
        case .failed(let message)?:
            ContentUnavailableView("Couldn’t read \((path as NSString).lastPathComponent)", systemImage: "exclamationmark.triangle",
                                   description: Text(message))
        case .loading?, nil:
            ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var pinch: some Gesture {
        CodePinchGesture.make(fontSize: $fontSize, pinchBase: $pinchBase) { CodeFontStore.standard.save(fontSize) }
    }
}

/// A file's header: beside the log on the file itself; in the sheet, whose pages have one for all (`CommitFilePager`), it is told
/// there what to say.
struct CommitFileChrome: ViewModifier {
    let header: CommitFileHeader
    /// The commit it is from, beside the log, which may have moved on to another.
    var commit: String? = nil
    let reading: CommitReading
    @Environment(\.closeFilesPane) private var close
    @Environment(\.commitFileInSheet) private var sheet
    @Environment(\.commitPlace) private var place

    func body(content: Content) -> some View {
        content
            .safeAreaBar(edge: .top, spacing: 0) {
                if !sheet { CommitFileBar(header: header, place: commit, close: close) }
            }
            .onChange(of: header, initial: true) { _, header in
                if let route = place?.route, reading.headers[route] != header { reading.headers[route] = header }
            }
    }
}

struct CommitFileBar: View {
    let header: CommitFileHeader
    /// "2 of 12", or the commit's hash.
    let place: String?
    let close: () -> Void

    var body: some View {
        PadPaneHeader(title: header.title) {
            Text([place, header.subtitle].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
        } trailing: {
            CommitFileMoreMenu(path: header.path, diffText: header.diff)
            MobileBarButton(symbol: "xmark", label: "Close file", action: close)
        }
    }
}

struct CommitFileMoreMenu: View {
    let path: String
    let diffText: String?

    var body: some View {
        TabsMoreMenu {
            Button("Copy path", systemImage: "doc.on.doc") { UIPasteboard.general.string = path }
            if let diffText, !diffText.isEmpty {
                Button("Copy diff", systemImage: "plus.forwardslash.minus") { UIPasteboard.general.string = diffText }
            }
        }
    }
}

/// Diff / Source under a file beside the log; in the sheet its pages have one for all (`CommitFilePager`), which this tells
/// where there is no source.
struct CommitFileSwitch: ViewModifier {
    @Bindable var reading: CommitReading
    let sourceless: Bool
    @Environment(\.commitFileInSheet) private var sheet
    @Environment(\.commitPlace) private var place

    func body(content: Content) -> some View {
        content
            .safeAreaBar(edge: .bottom, spacing: 0) {
                if !sheet { CommitFileBottomBar(source: $reading.source, sourceDisabled: sourceless) }
            }
            .onChange(of: sourceless, initial: true) { _, sourceless in
                guard let route = place?.route, reading.sourceless.contains(route) != sourceless else { return }
                if sourceless { reading.sourceless.insert(route) } else { reading.sourceless.remove(route) }
            }
    }
}

struct CommitFileBottomBar: View {
    @Environment(\.commitFileInSheet) private var sheet
    @Binding var source: Bool
    let sourceDisabled: Bool

    var body: some View {
        HStack {
            Picker("Show", selection: Binding(get: { source && !sourceDisabled }, set: { source = $0 })) {
                Text("Diff").tag(false)
                Text("Source").tag(true)
            }
            .pickerStyle(.segmented)
            .frame(width: 150)
            .disabled(sourceDisabled)
            Spacer()
        }
        .padding(.horizontal, 16)
        .padding(.top, sheet ? 24 : 0)
        .padding(.bottom, 4)
        .background {
            if sheet {
                LinearGradient(stops: [.init(color: .canvas.opacity(0), location: 0), .init(color: .canvas, location: 0.4)], startPoint: .top, endPoint: .bottom)
                    .ignoresSafeArea()
                    .allowsHitTesting(false)
            }
        }
    }
}

/// The rows the file screen draws, from a commit's diff or source, apart from the view so the tests read them.
enum CommitFileRows {
    enum Row: Equatable {
        case note(String)
        case hunk(String)
        case line(kind: DiffLine.Kind, number: Int?, text: AttributedString)
    }

    static func diff(_ diff: GitDiff, path: String) -> [Row] {
        var rows: [Row] = []
        if diff.binary {
            return [.note(GitChangesText.binary(old: diff.oldSize, new: diff.newSize, label: "Binary file"))]
        }
        let file = DiffFile(path: path, title: path, base: nil, diff: hunks(diff.text))
        if file.lines.isEmpty { rows.append(.note(diff.oldPath != nil ? "Renamed without changes." : "No lines changed (its mode or type did).")) }
        let text = file.highlighted()
        for (index, line) in file.lines.enumerated() {
            if line.kind == .hunk { rows.append(.hunk(line.text)) } else { rows.append(.line(kind: line.kind, number: line.number, text: text[index])) }
        }
        if diff.truncated { rows.append(.note("The diff is cut at the helper’s limit.")) }
        return rows
    }

    /// The file as the commit left it, the commit's additions tinted and its removals shown where they were.
    static func source(_ text: String, diff: GitDiff, path: String) -> [Row] {
        let whole = WholeFile(file: DiffFile(path: path, title: path, base: nil, diff: hunks(diff.text)), text: text)
        var rows: [Row] = whole.rows.map { .line(kind: $0.kind, number: $0.number, text: $0.text) }
        if whole.rows.isEmpty { rows.append(.note("The file is empty.")) }
        return rows
    }

    /// The patch from its first hunk on: git's header (`diff --git`, `index`, `---`, `+++`) names the file the screen
    /// already names, and `---`/`+++` would read as a removed and an added line.
    static func hunks(_ patch: String) -> String {
        guard let start = patch.range(of: "\n@@")?.lowerBound else { return patch.hasPrefix("@@") ? patch : "" }
        return String(patch[patch.index(after: start)...])
    }

    static func plain(_ text: String, path: String) -> [Row] {
        source(text, diff: GitDiff(path: path, text: ""), path: path)
    }
}

/// The code rows: numbers, sign, the line in the palette on its tint; hunk headers and notes between them.
struct CommitCodeList: View {
    let rows: [CommitFileRows.Row]
    let metrics: DiffMetrics

    /// Starts where it was read to, and keeps how far it is read (`CommitReading`).
    @Environment(\.commitPlace) private var place
    @State private var placed = false

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                        switch row {
                        case .note(let text):
                            Text(text)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                                .padding(16)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        case .hunk(let text):
                            DiffHunkRow(text: text, metrics: metrics)
                        case .line(let kind, let number, let text):
                            DiffLineRow(kind: kind, number: number, text: text, metrics: metrics)
                        }
                    }
                }
                .scrollTargetLayout()
                .padding(.vertical, 8)
            }
            .onScrollTargetVisibilityChange(idType: Int.self, threshold: 0.5) { rows in
                if placed, let place, let top = rows.min() { place.reading.tops[place.route] = top }
            }
            .task {
                if let top = place.flatMap({ $0.reading.tops[$0.route] }), top > 0, top < rows.count { proxy.scrollTo(top, anchor: .top) }
                // The rows it opened on are not where it was read to.
                try? await Task.sleep(for: .milliseconds(100))
                placed = true
            }
        }
        .background(Color.canvas)
    }
}
