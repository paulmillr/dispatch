import DispatchCore
import AppKit
import SwiftUI

/// One file's diff in the chat tool cards' style: Diff / Source, two line-number gutters, blue hunk headers, folds
/// for unmodified runs, syntax colour over the add and remove tints (F3a). Commits shows it for a commit's files and
/// for the uncommitted changes'.
///
/// Source shows the whole file when the caller can read it (`source`: the uncommitted changes read the working tree through
/// `FilesSource.read`); without a reader it shows the new side as far as the diff holds it, numbered as in the file,
/// with a row for each stretch the diff leaves out (a commit's version of a file is not readable through `files.git`).
/// The same reader fills the lines git leaves out between hunks when one of those rows is opened.
struct GitDiffView: View {
    let diff: GitDiff
    /// `diff`'s lines as the data layer parsed them off the main thread; nil parses them here.
    var parsed: GitDiffParsed?
    @Binding var mode: GitDiffMode
    /// Long lines wrap to the pane rather than scroll sideways; nil wraps in a compact split (`wraps`).
    @Binding var wrap: Bool?
    /// The status letter beside the path; nil draws none.
    var kind: GitChangeKind?
    /// Reads the file Source shows, as text; nil shows the diff's new side.
    var source: (@Sendable () async throws -> String)?
    /// Bumped to give the diff the keyboard (⏎ in the files' list).
    var focusRequest: UUID?
    /// esc while the diff has the keyboard: the caller's list takes it back.
    var onEscape: (() -> Void)?
    /// The files tab showing the diff: ⌘F finds in the diff while it has the keyboard (`FilesSession.diffFocused`), as
    /// the preview's find does on Files.
    var session: FilesSession?
    /// The diff takes the keyboard when it appears (a commit's file opened with ⏎ while its diff was loading).
    var focusOnAppear = false
    /// The files header names the file and has its options (`GitFileInfo`): no header here but the find's.
    var headless = false

    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography
    /// Narrower than `FilesView.columnsWidth`: one gutter in Diff, lines wrapped unless the wrap button said otherwise,
    /// Diff | Source as glyphs.
    @Environment(\.filesCompact) private var compact
    @State private var model = GitDiffLines()
    /// Bumped when a hunk coloured in the background is ready: its rows draw again, in colour.
    @State private var coloredHunks = 0
    @State private var opened: Set<Int> = []
    /// The `Gap.hunk` of every gap between hunks the user opened; its lines show once the file is read.
    @State private var openedGaps: Set<Int> = []
    @State private var allOpen = false
    @State private var loaded: GitSourceText?
    @State private var cursor: Int?
    @FocusState private var focused: Bool
    /// ⌘F's find in the diff's lines: "n of m", ⏎ and ⇧⏎ step, esc closes.
    @State private var find = FilePreviewFind()
    @FocusState private var findFocused: Bool

    private struct SourceKey: Equatable {
        let reading: Bool
        let path: String
        /// The diff changes when the file does: the text is read again.
        let text: String
    }

    var body: some View {
        model.prepare(diff, parsed: parsed, theme: theme)
        _ = coloredHunks
        let rows = displayRows()
        // Source reads the file; so does Diff once a gap between hunks is opened (its lines are the file's).
        let wantsGaps = !model.presentation.gaps.isEmpty && (allOpen || !openedGaps.isEmpty)
        let key = SourceKey(reading: (mode == .source || wantsGaps) && source != nil && !isBinary, path: diff.path,
                            text: diff.text)
        return VStack(spacing: 0) {
            if !headless {
                header
                Rectangle().fill(theme.border).frame(height: 1)
            } else if find.open {
                HStack { Spacer(minLength: 0); findField }.padding(.horizontal, 12).frame(height: 34)
                Rectangle().fill(theme.border).frame(height: 1)
            }
            content(rows)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(theme.terminal)
        .background {
            // ⌘F while the diff has the keyboard, wherever the menu routes Edit › Find; opening twice is harmless.
            Button(action: openFind) { Color.clear.frame(width: 0, height: 0) }
                .buttonStyle(.plain).opacity(0).allowsHitTesting(false)
                .keyboardShortcut(focused && !isBinary ? KeyboardShortcut("f", modifiers: .command) : nil)
                .accessibilityHidden(true)
        }
        .task(id: key) {
            guard key.reading, let source else { return }
            if loaded?.path != diff.path { loaded = GitSourceText(path: diff.path, state: .loading) }
            let state: GitSourceText.State
            do { state = .text(try await source()) } catch is CancellationError { return } catch {
                state = .failed(error.localizedDescription)
            }
            guard !Task.isCancelled else { return }
            loaded = GitSourceText(path: diff.path, state: state)
        }
        .onChange(of: diff.path) {
            opened = []
            openedGaps = []
            allOpen = false
            cursor = nil
        }
        .onChange(of: mode) { cursor = nil }
        .onChange(of: focusRequest) { focused = true }
        .onChange(of: focused || findFocused) { _, has in session?.diffFocused = has }
        .onChange(of: session?.findRequest) { if session?.diffFocused == true { openFind() } }
        .onDisappear { if focused || findFocused { session?.diffFocused = false } }
        .onAppear { if focusOnAppear { DispatchQueue.main.async { focused = true } } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-diff")
    }

    private var isBinary: Bool { diff.binary || model.presentation.binary }

    /// The lines wrap: as the wrap button set them, else in a compact split.
    private var wraps: Bool { wrap ?? compact }

    /// Diff numbers its lines in one gutter in a compact split: the new side's number, a removed line's old one faint.
    private var oneGutter: Bool { compact && mode == .diff }

    /// The read file, when it is this diff's.
    private var sourceText: String? {
        guard let loaded, loaded.path == diff.path, case .text(let text) = loaded.state else { return nil }
        return text
    }

    // MARK: Header

    private var header: some View {
        let presentation = model.presentation
        let title = TextRendering.visible(diff.oldPath.map { $0 == diff.path ? diff.path : "\($0) → \(diff.path)" } ?? diff.path)
        return HStack(spacing: 10) {
            if let kind { GitChangeBadge(kind: kind, side: 18, plain: true) }
            Text(verbatim: title)
                .font(typography, .content)
                .foregroundStyle(theme.ink)
                .lineLimit(1).truncationMode(.middle)
                .layoutPriority(1)
                .accessibilityIdentifier("git-diff-path")
            // The file's counts as the files' list draws them.
            GitCounts(additions: isBinary ? nil : presentation.additions, deletions: isBinary ? nil : presentation.deletions,
                      binary: isBinary ? GitChangesText.binary(old: diff.oldSize, new: diff.newSize, kind: kind) : nil)
                .font(typography, .body)
                .accessibilityIdentifier("git-diff-meta")
            Spacer(minLength: 0)
            if find.open { findField }
            if !isBinary {
                // The file's whole diff as git prints it: a line's selection takes one line at a time.
                Button { GitPasteboard.copy(diff.text) } label: {
                    Image(systemName: "doc.on.clipboard").font(.system(size: 11)).frame(width: 14, height: 14)
                }
                .buttonStyle(FilePreviewIconButtonStyle(on: false))
                .help("Copy the diff")
                .accessibilityLabel("Copy diff")
                .accessibilityIdentifier("git-diff-copy")
            }
            Button { wrap = !wraps } label: {
                FileWrapGlyph().frame(width: 14, height: 14)
            }
            .buttonStyle(FilePreviewIconButtonStyle(on: wraps))
            .help(wraps ? "Don’t wrap lines" : "Wrap lines")
            .accessibilityLabel("Wrap lines")
            .accessibilityValue(wraps ? "on" : "off")
            .accessibilityIdentifier("git-diff-wrap")
            GitDiffModePicker(mode: $mode, glyphs: compact)
        }
        .padding(.horizontal, 14)
        .frame(height: 40)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("git-diff-header")
    }

    private var findField: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(.system(size: 10)).foregroundStyle(theme.muted)
            TextField("Find in diff", text: $find.query)
                .textFieldStyle(.plain)
                .focused($findFocused)
                .onSubmit { if NSEvent.modifierFlags.contains(.shift) { find.previous() } else { find.next() } }
                .onKeyPress(.escape) { closeFind(); return .handled }
                .onExitCommand { closeFind() }
                .onChange(of: find.query) { find.current = 0; find.step += 1 }
                .accessibilityIdentifier("git-diff-find")
            if !find.query.isEmpty {
                Text(find.total == 0 ? "none" : "\(min(find.current + 1, find.total)) of \(find.total)")
                    .foregroundStyle(theme.muted)
                    .fixedSize()
                    .accessibilityIdentifier("git-diff-find-count")
            }
        }
        .font(typography, .label)
        .padding(.horizontal, 8)
        .frame(width: 190, height: 22)
        .background(theme.window, in: RoundedRectangle(cornerRadius: 5))
        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(theme.border))
    }

    private func openFind() {
        guard !isBinary else { return }
        find.open = true
        DispatchQueue.main.async { findFocused = true }
    }

    private func closeFind() {
        find.open = false
        find.query = ""
        focused = true
    }

    /// The query's matches among the rows shown, in reading order (the row each is on): only while the find is open.
    private func findMatches(_ rows: [GitDiffDisplayRow]) -> [TextOccurrences.Match] {
        guard find.open, !find.query.isEmpty else { return [] }
        return TextOccurrences.scan(of: find.query, in: rows.lazy.map { model.text(of: $0) ?? "" }, limit: 10_000)
    }

    /// The find's query marked in a line's code.
    private func marked(_ code: AttributedString) -> AttributedString {
        find.open ? ChatSearchHighlight.text(code, query: find.query, theme: theme) : code
    }

    // MARK: Body

    /// What the scroll view lists, by mode: the diff's rows, the read file's lines, or the diff's new side.
    private func displayRows() -> [GitDiffDisplayRow] {
        guard !isBinary else { return [] }
        if mode == .diff {
            let lines = sourceText.map { model.sourceLineCount($0, theme: theme) }
            return model.diffRows(opened: opened, allOpen: allOpen, openedGaps: openedGaps,
                                  sourceLines: lines, truncated: diff.truncated)
        }
        if source == nil { return model.newSideRows(truncated: diff.truncated) }
        if let sourceText { return model.sourceRows(sourceText, theme: theme) }
        return []
    }

    @ViewBuilder private func content(_ rows: [GitDiffDisplayRow]) -> some View {
        if isBinary {
            notice(GitChangesText.binary(old: diff.oldSize, new: diff.newSize, kind: kind), identifier: "git-diff-binary")
        } else if mode == .source, source != nil, loaded?.path != diff.path || loaded?.isLoading == true {
            GitDelayedSpinner()
        } else if mode == .source, source != nil, let loaded, case .failed(let message) = loaded.state {
            notice(message, identifier: "git-diff-source-error")
        } else if rows.isEmpty || (mode == .diff && model.presentation.hunks.isEmpty) {
            if mode == .source {
                notice(GitChangesText.emptySource(model.presentation, kind: kind, read: source != nil),
                       identifier: "git-diff-empty")
            } else {
                notice(model.presentation.notes.isEmpty ? "No changes to the file’s text"
                       : model.presentation.notes.joined(separator: "\n"), identifier: "git-diff-empty")
            }
        } else {
            rowsView(rows)
        }
    }

    private func notice(_ text: String, identifier: String) -> some View {
        Text(verbatim: text)
            .font(typography, .label)
            .foregroundStyle(theme.muted)
            .multilineTextAlignment(.center)
            .lineSpacing(3)
            .textSelection(.enabled)
            .padding(.horizontal, 30)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .accessibilityIdentifier(identifier)
    }

    private func rowsView(_ rows: [GitDiffDisplayRow]) -> some View {
        let metrics = FilePreviewMetrics.metrics(theme.typography)
        let whole = mode == .source && sourceText != nil
        let single = mode == .source
        let gutter = Self.gutterWidth(digits: model.digits(source: whole),
                                      digitWidth: metrics.digitWidth * (theme.typography.size - 1.5) / theme.typography.size)
        let codeLeading = single ? 14 + gutter + 10 + 14 : oneGutter ? gutter + 14 : gutter * 2 + 14
        // Opened gaps draw the read file's lines among the diff's: the widest of either sets the width.
        let gapLines = !single && rows.contains { if case .diff(.gapLine) = $0 { return true }; return false }
        let widest = gapLines ? max(model.widest(source: false), model.widest(source: true)) : model.widest(source: whole)
        let contentWidth = codeLeading + CGFloat(widest) * metrics.digitWidth + 14
        let matches = findMatches(rows)
        let found = matches.indices.contains(find.current) ? matches[find.current].line : nil
        return GeometryReader { geometry in
            // Every row as wide as the widest line, so the tints run the whole width when scrolled sideways (the code
            // font is monospaced: characters times the digit's advance); wrapped, as wide as the pane.
            let width = wraps ? geometry.size.width : max(geometry.size.width, contentWidth.rounded(.up))
            let page = max(1, Int(geometry.size.height / metrics.rowHeight) - 2)
            ScrollViewReader { proxy in
                ScrollView(wraps ? [.vertical] : [.horizontal, .vertical]) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(rows, id: \.self) { row in
                            self.row(row, gutter: gutter, width: width, metrics: metrics)
                                .background(found.map { rows[$0] == row } == true ? theme.yellow.opacity(0.18)
                                            : focused && cursorRow(rows) == row ? theme.ink.opacity(0.06) : .clear)
                        }
                    }
                    .padding(.top, 4)
                    .padding(.bottom, 10)
                    // At least the pane's height, from the top: a two-axis scroll view centres smaller content.
                    .frame(minWidth: width, minHeight: geometry.size.height, alignment: .topLeading)
                    .background(alignment: .topLeading) {
                        if single {
                            Rectangle().fill(theme.border).frame(width: 1).padding(.leading, 14 + gutter + 10)
                        }
                    }
                }
                .focusable()
                .focusEffectDisabled()
                .focused($focused)
                .onKeyPress(.downArrow) { move(1, rows, proxy) }
                .onKeyPress(.upArrow) { move(-1, rows, proxy) }
                .onKeyPress(.pageDown) { move(page, rows, proxy) }
                .onKeyPress(.pageUp) { move(-page, rows, proxy) }
                .onKeyPress(.home) { move(-rows.count, rows, proxy) }
                .onKeyPress(.end) { move(rows.count, rows, proxy) }
                .onKeyPress(.return) { openFold(at: cursorRow(rows)) }
                .onKeyPress(.space) { openFold(at: cursorRow(rows)) }
                .onKeyPress(.escape) {
                    guard let onEscape else { return .ignored }
                    onEscape()
                    return .handled
                }
                .onChange(of: find.step) { if let found { proxy.scrollTo(rows[found], anchor: .center) } }
                .onChange(of: matches.count, initial: true) {
                    if find.total != matches.count { find.total = matches.count }
                    if find.current >= matches.count, find.current != 0 { find.current = 0 }
                }
            }
        }
        .font(theme.typography.codeFont())
        .accessibilityIdentifier("git-diff-rows")
    }

    /// One hunk as git prints it: its header, then each line with its mark (`+`, `-`, a space).
    static func hunkText(_ presentation: GitDiffPresentation, _ index: Int) -> String {
        guard presentation.hunks.indices.contains(index) else { return "" }
        let hunk = presentation.hunks[index]
        var lines = [hunk.section.isEmpty ? hunk.range : hunk.range + " " + hunk.section]
        for line in presentation.lines[hunk.lines] {
            let mark = switch line.kind { case .added: "+"; case .removed: "-"; case .context: " " }
            lines.append(mark + line.text)
            if line.noNewline { lines.append("\\ No newline at end of file") }
        }
        return lines.joined(separator: "\n") + "\n"
    }

    /// A gutter at 11 pt: the design's 34 pt, wider only for line numbers past four digits.
    static func gutterWidth(digits: Int, digitWidth: CGFloat) -> CGFloat {
        max(34, (CGFloat(digits) * digitWidth + 12).rounded(.up))
    }

    private func cursorRow(_ rows: [GitDiffDisplayRow]) -> GitDiffDisplayRow? {
        guard let cursor, rows.indices.contains(cursor) else { return nil }
        return rows[cursor]
    }

    /// The keyboard's row in the focused diff: ↑↓, page up and down, home and end move it and scroll it into view.
    private func move(_ delta: Int, _ rows: [GitDiffDisplayRow], _ proxy: ScrollViewProxy) -> KeyPress.Result {
        guard !rows.isEmpty else { return .ignored }
        let next = min(max((cursor ?? (delta > 0 ? -1 : rows.count)) + delta, 0), rows.count - 1)
        cursor = next
        proxy.scrollTo(rows[next])
        return .handled
    }

    /// ⏎ or space on the keyboard's row: a fold or gap opens.
    private func openFold(at row: GitDiffDisplayRow?) -> KeyPress.Result {
        switch row {
        case .diff(.fold(let start, _))?:
            open(start, all: NSEvent.modifierFlags.contains(.option))
        case .diff(.gap(let hunk, _))? where source != nil:
            openGap(hunk, all: NSEvent.modifierFlags.contains(.option))
        default:
            return .ignored
        }
        return .handled
    }

    private func open(_ start: Int, all: Bool) {
        if all { allOpen = true } else { opened.insert(start) }
    }

    /// Opening a gap asks for the file when it is not read yet (the source task runs once a gap is open); its lines
    /// replace the row when the text arrives.
    private func openGap(_ hunk: Int, all: Bool) {
        if all { allOpen = true } else { openedGaps.insert(hunk) }
    }

    /// The gap's row: a button that fills it from the file when there is a reader, else a line saying what git left
    /// out (a commit's file is not readable here).
    @ViewBuilder private func gapRow(_ hunk: Int, count: Int, width: CGFloat) -> some View {
        let label = HStack(spacing: 8) {
            if source != nil { Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold)) }
            Text(verbatim: GitChangesText.unmodified(count))
            if source != nil, allOpen || openedGaps.contains(hunk), let loaded, loaded.path == diff.path,
               case .failed(let message) = loaded.state {
                Text(verbatim: "· \(message)").foregroundStyle(theme.yellow)
            }
        }
        .font(typography, .body)
        .foregroundStyle(theme.muted)
        .lineLimit(1)
        .padding(.horizontal, 14)
        .frame(minWidth: width, minHeight: 22, maxHeight: 22, alignment: .leading)
        .background(Chrome.window)
        .overlay(alignment: .top) { Rectangle().fill(theme.border).frame(height: 1) }
        .overlay(alignment: .bottom) { Rectangle().fill(theme.border).frame(height: 1) }
        .contentShape(Rectangle())
        if source != nil {
            Button { openGap(hunk, all: NSEvent.modifierFlags.contains(.option)) } label: { label }
                .buttonStyle(.plain)
                .help("Show the \(FilesFormatting.count(count)) lines from the file · ⌥-click shows every fold")
                .accessibilityIdentifier("git-diff-gap-\(hunk)")
        } else {
            label
                .help("Lines git left out of the diff")
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("git-diff-gap-\(hunk)")
        }
    }

    // MARK: Rows

    @ViewBuilder private func row(_ row: GitDiffDisplayRow, gutter: CGFloat, width: CGFloat,
                                  metrics: FilePreviewMetrics.Metrics) -> some View {
        switch row {
        case .diff(.hunk(let index)):
            let hunk = model.presentation.hunks[index]
            HStack(spacing: 10) {
                Text(verbatim: hunk.range).foregroundStyle(theme.blue)
                if !hunk.section.isEmpty { Text(verbatim: hunk.section).foregroundStyle(theme.muted) }
            }
            .font(theme.typography.codeFont(offset: -1))
            .lineLimit(1)
            .fixedSize(horizontal: !wraps, vertical: false)
            .padding(.horizontal, 14)
            .frame(minWidth: width, minHeight: 22, maxHeight: 22, alignment: .leading)
            .background(theme.blue.opacity(0.07))
            .contentShape(Rectangle())
            .contextMenu {
                Button("Copy Hunk") { GitPasteboard.copy(Self.hunkText(model.presentation, index)) }
                Button("Copy Diff") { GitPasteboard.copy(diff.text) }
            }
            .help("Right-click to copy the hunk")
            .padding(.vertical, 4)
            .accessibilityElement(children: .combine)
            .accessibilityAction(named: "Copy Hunk") { GitPasteboard.copy(Self.hunkText(model.presentation, index)) }
            .accessibilityIdentifier("git-diff-hunk-\(index)")
        case .diff(.line(let index)):
            diffLine(index, gutter: gutter, width: width, metrics: metrics)
        case .diff(.fold(let start, let count)):
            Button {
                open(start, all: NSEvent.modifierFlags.contains(.option))
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
                    Text(verbatim: GitChangesText.unmodified(count))
                }
                .font(typography, .body)
                .foregroundStyle(theme.muted)
                .padding(.horizontal, 14)
                .frame(minWidth: width, minHeight: 22, maxHeight: 22, alignment: .leading)
                .background(Chrome.window)
                .overlay(alignment: .top) { Rectangle().fill(theme.border).frame(height: 1) }
                .overlay(alignment: .bottom) { Rectangle().fill(theme.border).frame(height: 1) }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("Show the \(FilesFormatting.count(count)) lines · ⌥-click shows every fold")
            .accessibilityIdentifier("git-diff-fold-\(start)")
        case .diff(.gap(let hunk, let count)):
            gapRow(hunk, count: count, width: width)
        case .diff(.gapLine(let old, let new)):
            gapLine(old: old, new: new, gutter: gutter, width: width, metrics: metrics)
        case .diff(.noNewline(let index)):
            Text("No newline at end of file")
                .font(typography, .caption)
                .foregroundStyle(theme.muted)
                .padding(.leading, mode == .diff ? gutter * (oneGutter ? 1 : 2) + 14 : 14 + gutter + 10 + 14)
                .frame(minWidth: width, minHeight: 18, alignment: .leading)
                .accessibilityIdentifier("git-diff-no-newline-\(index)")
        case .diff(.omitted(let after, let count)):
            Text("\(FilesFormatting.count(count)) \(count == 1 ? "line" : "lines") not in the diff")
                .font(typography, .body)
                .foregroundStyle(theme.muted)
                .padding(.horizontal, 14)
                .frame(minWidth: width, minHeight: 22, maxHeight: 22, alignment: .leading)
                .background(Chrome.window)
                .accessibilityIdentifier("git-diff-omitted-\(after)")
        case .source(let index):
            sourceLine(index, gutter: gutter, width: width, metrics: metrics)
        case .truncated:
            Text("Output cut at the helper’s bound")
                .font(typography, .body)
                .foregroundStyle(theme.yellow)
                .padding(.horizontal, 14)
                .frame(minWidth: width, minHeight: 26, alignment: .leading)
                .accessibilityIdentifier("git-diff-truncated")
        }
    }

    private func diffLine(_ index: Int, gutter: CGFloat, width: CGFloat, metrics: FilePreviewMetrics.Metrics) -> some View {
        let line = model.presentation.lines[index]
        let single = mode == .source
        let tint: Color = switch line.kind {
        case .added where !single: theme.green.opacity(0.10)
        case .removed: theme.red.opacity(0.10)
        default: .clear
        }
        let sign = line.kind == .added ? "+" : line.kind == .removed ? "−" : ""
        let code = marked(model.attributed(index, theme: theme) { coloredHunks &+= 1 })
        // The 11 pt numbers sit on the 12.5 pt code's baseline.
        return HStack(alignment: .firstTextBaseline, spacing: 0) {
            if single {
                number(line.new, width: gutter).padding(.leading, 14).padding(.trailing, 10 + 14)
            } else {
                if oneGutter {
                    number(line.new ?? line.old, width: gutter, faint: line.new == nil)
                } else {
                    number(line.old, width: gutter)
                    number(line.new, width: gutter)
                }
                Text(verbatim: sign)
                    .foregroundStyle(line.kind == .added ? theme.green : theme.red)
                    .frame(width: 14)
            }
            Text(code)
                .textSelection(.enabled)
                .fixedSize(horizontal: !wraps, vertical: true)
            Spacer(minLength: 0)
        }
        // Exactly the text preview's 20 pt row, the line centred in it: unwrapped rows never wrap, and the baseline
        // alignment of 11 pt numbers with 12.5 pt code would otherwise make the row taller than its text.
        .frame(minWidth: width, maxWidth: wraps ? width : nil, minHeight: metrics.rowHeight,
               maxHeight: wraps ? nil : metrics.rowHeight, alignment: .leading)
        .background(tint)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Self.spoken(single ? [line.new] : [line.old, line.new], sign: single ? "" : sign, code))
        .accessibilityIdentifier("git-diff-line-\(index)")
    }

    /// An unmodified line of an opened gap, from the read file, numbered on both sides like the diff's own.
    private func gapLine(old: Int, new: Int, gutter: CGFloat, width: CGFloat,
                         metrics: FilePreviewMetrics.Metrics) -> some View {
        let code = marked(model.sourceAttributed(new - 1, theme: theme))
        return HStack(alignment: .firstTextBaseline, spacing: 0) {
            if !oneGutter { number(old, width: gutter) }
            number(new, width: gutter)
            Color.clear.frame(width: 14, height: 1)
            Text(code)
                .foregroundStyle(theme.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: !wraps, vertical: true)
            Spacer(minLength: 0)
        }
        .frame(minWidth: width, maxWidth: wraps ? width : nil, minHeight: metrics.rowHeight,
               maxHeight: wraps ? nil : metrics.rowHeight, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Self.spoken([old, new], code))
        .accessibilityIdentifier("git-diff-gap-line-\(new)")
    }

    private func sourceLine(_ index: Int, gutter: CGFloat, width: CGFloat, metrics: FilePreviewMetrics.Metrics) -> some View {
        let code = marked(model.sourceAttributed(index, theme: theme))
        return HStack(alignment: .firstTextBaseline, spacing: 0) {
            number(index + 1, width: gutter).padding(.leading, 14).padding(.trailing, 10 + 14)
            Text(code)
                .foregroundStyle(theme.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: !wraps, vertical: true)
            Spacer(minLength: 0)
        }
        .frame(minWidth: width, maxWidth: wraps ? width : nil, minHeight: metrics.rowHeight,
               maxHeight: wraps ? nil : metrics.rowHeight, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Self.spoken([index + 1], code))
        .accessibilityIdentifier("git-diff-source-line-\(index + 1)")
    }

    /// A row as VoiceOver reads it: its numbers, its sign and its code. On macOS 27 a selectable Text stays an element
    /// of its own, so `.combine` alone would read the numbers only.
    static func spoken(_ numbers: [Int?], sign: String = "", _ code: AttributedString) -> String {
        (numbers.compactMap { $0.map(String.init) } + [sign, String(code.characters)])
            .filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }.joined(separator: ", ")
    }

    private func number(_ value: Int?, width: CGFloat, faint: Bool = false) -> some View {
        Text(verbatim: value.map(String.init) ?? "")
            .font(theme.typography.codeFont(offset: -1.5))
            .foregroundStyle(faint ? theme.muted.opacity(0.5) : theme.muted)
            .frame(width: width - 8, alignment: .trailing)
            .padding(.trailing, 8)
    }
}

/// A row of the diff's scroll view; hashable, so it is also the row's identity.
enum GitDiffDisplayRow: Hashable, Sendable {
    case diff(GitDiffPresentation.Row)
    /// A line of the file Source read.
    case source(Int)
    /// "Output cut at the helper’s bound" under a diff the helper cut.
    case truncated
}

/// Source's read of the file, per path.
struct GitSourceText: Equatable {
    enum State: Equatable {
        case loading
        case text(String)
        case failed(String)
    }

    let path: String
    let state: State

    var isLoading: Bool { state == .loading }
}

/// The parsed diff, its colour and its widths, computed once per diff and theme (as `FileTextLines` does for the
/// preview), never per frame. A hunk is coloured when one of its rows first draws, so a 2 MB diff costs only the
/// hunks scrolled to; a long one is coloured off the main thread, its rows in plain ink until then.
@MainActor final class GitDiffLines {
    private struct Key: Equatable {
        let diff: GitDiff
        let theme: ChatTheme
    }

    private struct RowsKey: Equatable {
        let newSide: Bool
        let opened: Set<Int>
        let allOpen: Bool
        let openedGaps: Set<Int>
        let sourceLines: Int?
        let truncated: Bool
    }

    private var key: Key?
    private(set) var presentation = GitDiffPresentation()
    /// The hunk each line belongs to.
    private var hunkOf: [Int] = []
    /// Each hunk's text in UTF-8 bytes, which decides where it is coloured.
    private var hunkBytes: [Int] = []
    private var colored: [Int: [AttributedString]] = [:]
    /// The hunks being coloured off the main thread, and the colouring they belong to: a new diff or theme starts
    /// another, and what the last one finishes is dropped.
    private var coloring: Set<Int> = []
    private var coloringGeneration = 0
    /// A hunk longer than this is coloured off the main thread: lexing 64 KB took about 30 ms, a few frames.
    static let inlineColoring = 8 * 1024
    private var widestDiff = 0
    private var digitsDiff = 1
    private var rowsKey: RowsKey?
    private var rows: [GitDiffDisplayRow] = []
    private var source = FileTextLines()
    private var sourceText: String?
    private var sourceRows: [GitDiffDisplayRow] = []
    private var widestSource = 0

    /// `parsed`: the diff's lines as the data layer parsed them off the main thread, else parsed here.
    func prepare(_ diff: GitDiff, parsed: GitDiffParsed? = nil, theme: ChatTheme) {
        let key = Key(diff: diff, theme: theme)
        guard key != self.key else { return }
        let reparse = self.key?.diff != diff
        self.key = key
        colored = [:]
        coloring = []
        coloringGeneration &+= 1
        sourceText = nil
        guard reparse else { return }
        presentation = diff.binary ? GitDiffPresentation()
            : parsed?.presentation ?? GitDiffPresentation.parse(diff.text)
        hunkOf = Array(repeating: 0, count: presentation.lines.count)
        hunkBytes = presentation.hunks.map { hunk in
            presentation.lines[hunk.lines].reduce(0) { $0 + $1.text.utf8.count + 1 }
        }
        for (number, hunk) in presentation.hunks.enumerated() { for index in hunk.lines { hunkOf[index] = number } }
        widestDiff = presentation.lines.reduce(0) { max($0, min($1.text.count, FileTextLines.lineLimit + 2)) }
        digitsDiff = String(presentation.lines.reduce(0) { max($0, $1.old ?? 0, $1.new ?? 0) }).count
        rowsKey = nil
    }

    /// Digits of the largest line number shown: the read file's line count, else the diff's numbers.
    func digits(source: Bool) -> Int { source && sourceText != nil ? String(self.source.lines.count).count : digitsDiff }

    func widest(source: Bool) -> Int { source && sourceText != nil ? widestSource : widestDiff }

    func diffRows(opened: Set<Int>, allOpen: Bool, openedGaps: Set<Int>, sourceLines: Int?,
                  truncated: Bool) -> [GitDiffDisplayRow] {
        let key = RowsKey(newSide: false, opened: opened, allOpen: allOpen, openedGaps: openedGaps,
                          sourceLines: sourceLines, truncated: truncated)
        return cachedRows(key) {
            presentation.rows(opened: opened, allOpen: allOpen, openedGaps: openedGaps, sourceLines: sourceLines)
        }
    }

    func newSideRows(truncated: Bool) -> [GitDiffDisplayRow] {
        let key = RowsKey(newSide: true, opened: [], allOpen: false, openedGaps: [], sourceLines: nil, truncated: truncated)
        return cachedRows(key) { presentation.newSideRows() }
    }

    private func cachedRows(_ key: RowsKey, _ make: () -> [GitDiffPresentation.Row]) -> [GitDiffDisplayRow] {
        guard key != rowsKey else { return rows }
        rowsKey = key
        rows = make().map(GitDiffDisplayRow.diff)
        if key.truncated { rows.append(.truncated) }
        return rows
    }

    /// The read file's line count, preparing its lines (and colour) for Source and for opened gaps.
    func sourceLineCount(_ text: String, theme: ChatTheme) -> Int { sourceRows(text, theme: theme).count }

    func sourceRows(_ text: String, theme: ChatTheme) -> [GitDiffDisplayRow] {
        if sourceText != text {
            sourceText = text
            source = FileTextLines()
            source.prepare(.init(owner: ObjectIdentifier(source), count: text.utf8.count, language: key?.diff.path ?? "",
                                 theme: theme)) { text }
            sourceRows = source.lines.indices.map(GitDiffDisplayRow.source)
            widestSource = source.lines.reduce(0) { max($0, min($1.count, FileTextLines.lineLimit + 2)) }
        }
        return sourceRows
    }

    private func sourceLine(_ index: Int) -> String? { source.lines.indices.contains(index) ? source.lines[index] : nil }

    /// A row's line of code, as the find reads it: a diff line, a line of an opened gap or of Source; nil for a row
    /// with none (a hunk's header, a fold).
    func text(of row: GitDiffDisplayRow) -> String? {
        switch row {
        case .diff(.line(let index)): presentation.lines[index].text
        case .diff(.gapLine(_, let new)): sourceLine(new - 1)
        case .source(let index): sourceLine(index)
        default: nil
        }
    }

    func sourceAttributed(_ index: Int, theme: ChatTheme) -> AttributedString {
        guard source.lines.indices.contains(index) else { return AttributedString(" ") }
        return source.attributed(index, theme: theme)
    }

    /// A diff line's text in the file's colours. Each side of its hunk is highlighted as one text, so a string or
    /// comment that spans lines colours through, and a removed line never changes how an added one lexes. A hunk over
    /// `inlineColoring` is coloured off the main thread: its lines come back in plain ink, and `colored` is called on
    /// the main thread once its colours are ready.
    func attributed(_ index: Int, theme: ChatTheme,
                    colored ready: @escaping @MainActor () -> Void = {}) -> AttributedString {
        let line = presentation.lines[index]
        if line.text.isEmpty { return AttributedString(" ") }
        if line.text.utf8.count > FileTextLines.lineLimit {
            let bounded = TextRendering.prefix(line.text, scalars: FileTextLines.lineLimit)
            if bounded.truncated {
                var text = AttributedString(TextRendering.visible(bounded.text) + " …")
                text.foregroundColor = theme.ink
                return text
            }
        }
        let number = hunkOf[index]
        let hunk = presentation.hunks[number]
        let offset = index - hunk.lines.lowerBound
        if let lines = colored[number] {
            return lines.indices.contains(offset) ? lines[offset] : AttributedString(TextRendering.visible(line.text))
        }
        let path = key?.diff.path ?? ""
        let members = Array(presentation.lines[hunk.lines])
        guard hunkBytes[number] > Self.inlineColoring else {
            let lines = Self.color(members, path: path, theme: theme)
            colored[number] = lines
            return lines.indices.contains(offset) ? lines[offset] : AttributedString(TextRendering.visible(line.text))
        }
        if coloring.insert(number).inserted {
            let generation = coloringGeneration
            Task { [weak self] in
                let lines = await Self.colorAway(members, path: path, theme: theme)
                guard let self, self.coloringGeneration == generation else { return }
                self.coloring.remove(number)
                self.colored[number] = lines
                ready()
            }
        }
        var plain = AttributedString(TextRendering.visible(line.text))
        plain.foregroundColor = theme.ink
        return plain
    }

    @concurrent nonisolated private static func colorAway(_ lines: [GitDiffPresentation.Line], path: String,
                                                          theme: ChatTheme) async -> [AttributedString] {
        color(lines, path: path, theme: theme)
    }

    nonisolated private static func color(_ lines: [GitDiffPresentation.Line], path: String,
                                          theme: ChatTheme) -> [AttributedString] {
        var result = lines.map { line -> AttributedString in
            var text = AttributedString(TextRendering.visible(line.text))
            text.foregroundColor = theme.ink
            return text
        }
        guard SyntaxHighlight.language(path) != "text" else { return result }
        for side in [GitDiffPresentation.Kind.removed, .added] {
            // The old side is the unmodified and removed lines, the new side the unmodified and added ones; unmodified
            // lines keep the new side's colours.
            let members = lines.indices.filter { lines[$0].kind == .context || lines[$0].kind == side }
            let joined = members.map { lines[$0].text.count > FileTextLines.lineLimit ? "" : lines[$0].text }
                .joined(separator: "\n")
            guard !members.isEmpty, joined.utf16.count <= 65_536 else { continue }
            let colored = SyntaxHighlight.lines(joined, language: path, theme: theme)
            guard colored.count == members.count else { continue }
            for (position, member) in members.enumerated() where lines[member].kind == side || side == .added {
                result[member] = colored[position]
            }
        }
        return result
    }
}

/// The Diff / Source switch in the diff's header (`.seg` at 20 pt).
struct GitDiffModePicker: View {
    @Environment(\.appTypography) private var typography
    @Binding var mode: GitDiffMode
    /// A compact split's header: each mode as a glyph, its name in the help and for VoiceOver.
    var glyphs = false
    /// What the panel calls the whole file (`GitFileInfo`).
    var source = "Source"
    @Environment(\.chatTheme) private var theme

    var body: some View {
        HStack(spacing: 1) {
            segment("Diff", .diff, symbol: "plus.forwardslash.minus", help: "Show the changes")
            segment(source, .source, symbol: "doc.plaintext", help: "Show the whole file")
        }
        .glassSegmentTrack(fallback: Chrome.palette.control, corner: 5, inset: 1)
        .fixedSize()
    }

    private func segment(_ title: String, _ value: GitDiffMode, symbol: String, help: String) -> some View {
        let palette = Chrome.palette
        let on = mode == value
        return Button { mode = value } label: {
            Group {
                if glyphs {
                    Image(systemName: symbol).font(.system(size: typography.size(offset: -2.5), weight: .medium))
                        .frame(width: typography.expanded(16))
                } else {
                    Text(title).font(typography, .body)
                }
            }
                .foregroundStyle(on ? palette.ink : palette.muted)
                .padding(.horizontal, 8)
                .frame(height: 20)
                .glassSegmentPill(on, fallback: palette.selectedControl)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(help)
        .accessibilityLabel(title)
        .accessibilityIdentifier("git-diff-mode-\(value.rawValue)")
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}
