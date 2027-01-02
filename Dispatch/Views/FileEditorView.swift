import DispatchCore
import AppKit
import SwiftUI

/// The text view of one edited file, kept with the edit (`FilesSession.editor`) rather than by the view that shows it:
/// its undo, selection and scroll last while the tab shows its terminal or another tab. It looks and measures as the
/// preview does (`FileTextView`), so starting to edit moves nothing, but holds the file's own text.
@MainActor final class FileEditor: NSObject, NSTextViewDelegate, NSTextStorageDelegate {
    let edit: FileEdit
    let scroll = NSScrollView()
    let text: FileEditorTextView
    /// The text has characters that do not show, which the preview spells out.
    private(set) var hidesCharacters = false
    private let language: String
    private let undo = UndoManager()
    private var shownGeneration: Int?
    private var theme: ChatTheme?
    private var metrics: FilePreviewMetrics.Metrics?
    private var base: [NSAttributedString.Key: Any] = [:]
    private var wrap = true
    private var lineNumbers = true

    // Colours and find's marks are the layout's temporary attributes: the text and its undo know nothing of them.
    private var tracking = FileTextTracking("")
    private var tokens: [SyntaxScanner.Token] = []
    private var scan: Task<Void, Never>?
    private var query = ""
    private var current = 0
    private var matches: [NSRange] = []
    private var marked = false
    private var scrolledStep = 0
    /// Text this long is coloured on every key; longer text once typing pauses, read off the main thread.
    private static let quick = 16_384

    init(_ edit: FileEdit) {
        self.edit = edit
        language = SyntaxHighlight.language(edit.name)
        text = FileEditorTextView(usingTextLayoutManager: false)
        super.init()
        scroll.drawsBackground = false
        scroll.automaticallyAdjustsContentInsets = false
        scroll.contentInsets = NSEdgeInsetsZero
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.scrollerStyle = .overlay
        text.layoutManager?.allowsNonContiguousLayout = true
        text.layoutManager?.showsControlCharacters = true
        text.isRichText = false
        text.importsGraphics = false
        text.allowsUndo = true
        text.usesFindBar = false
        text.usesFontPanel = false
        text.drawsBackground = false
        // Code is written as typed: nothing is corrected, replaced, completed or sent anywhere for a suggestion.
        text.isAutomaticQuoteSubstitutionEnabled = false
        text.isAutomaticDashSubstitutionEnabled = false
        text.isAutomaticTextReplacementEnabled = false
        text.isAutomaticSpellingCorrectionEnabled = false
        text.isAutomaticTextCompletionEnabled = false
        text.isAutomaticLinkDetectionEnabled = false
        text.isAutomaticDataDetectionEnabled = false
        text.isContinuousSpellCheckingEnabled = false
        text.isGrammarCheckingEnabled = false
        text.smartInsertDeleteEnabled = false
        text.inlinePredictionType = .no
        if #available(macOS 15, *) { text.writingToolsBehavior = .none }
        text.textContainer?.lineFragmentPadding = 0
        text.textContainer?.widthTracksTextView = false
        text.textContainerInset = NSSize(width: 14, height: 10)
        text.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        text.isVerticallyResizable = true
        text.autoresizingMask = [.width]
        text.setAccessibilityIdentifier("file-editor")
        text.setAccessibilityLabel("\(edit.name), editing")
        text.delegate = self
        text.textStorage?.delegate = self
        text.editor = self
        scroll.documentView = text
    }

    // MARK: Showing

    func show(theme: ChatTheme, metrics: FilePreviewMetrics.Metrics, wrap: Bool, lineNumbers: Bool) {
        let restyled = self.theme != theme
        self.theme = theme
        self.metrics = metrics
        self.wrap = wrap
        self.lineNumbers = lineNumbers
        if restyled { style(theme, metrics) }
        if shownGeneration != edit.generation { load() } else if restyled { restyle() }
        layoutGutter()
        scroll.hasHorizontalScroller = !wrap
        let minimum = NSSize(width: 0, height: scroll.contentSize.height)
        if text.minSize != minimum { text.minSize = minimum; text.sizeToFit() }
    }

    private func style(_ theme: ChatTheme, _ metrics: FilePreviewMetrics.Metrics) {
        let font = FileTextLines.font(theme.typography)
        let paragraph = NSMutableParagraphStyle()
        paragraph.minimumLineHeight = metrics.rowHeight
        paragraph.maximumLineHeight = metrics.rowHeight
        // The preview's rows (`FileTextLines.document`).
        base = [.font: font, .foregroundColor: NSColor(theme.ink), .paragraphStyle: paragraph,
                .baselineOffset: (metrics.rowHeight - metrics.lineHeight) / 2]
        text.selectedTextAttributes = [.backgroundColor: NSColor(theme.selection), .foregroundColor: NSColor(theme.selectedText)]
        text.numberColor = NSColor(theme.muted)
        text.currentNumberColor = NSColor(theme.ink)
        text.separatorColor = NSColor(theme.border)
        text.numberFont = font
        text.lineColor = NSColor(theme.ink).withAlphaComponent(0.05)
        text.insertionPointColor = NSColor(Chrome.content.accent)
        text.typingAttributes = base
    }

    /// The file's text, from the start or read again: another history, so undo begins anew.
    private func load() {
        let caret = shownGeneration == nil ? 0 : text.selectedRange().location
        let origin = scroll.contentView.bounds.origin
        shownGeneration = edit.generation
        scan?.cancel()
        marked = false
        text.textStorage?.setAttributedString(NSAttributedString(string: edit.loaded, attributes: base))
        tracking = FileTextTracking(edit.loaded as NSString)
        text.lineStarts = tracking.lineStarts
        text.indent = FileIndent.unit(of: edit.loaded)
        text.typingAttributes = base
        hidesCharacters = TextRendering.visible(edit.loaded) != edit.loaded
        undo.removeAllActions()
        edit.current = { [text] in text.string }
        text.setSelectedRange(NSRange(location: min(caret, (text.string as NSString).length), length: 0))
        colour(whole: true)
        text.updateCurrentLine()
        if caret > 0 || origin.y > 0 { scroll.contentView.scroll(to: origin) }
    }

    private func restyle() {
        guard let storage = text.textStorage else { return }
        storage.setAttributes(base, range: NSRange(location: 0, length: storage.length))
        colour(whole: true)
    }

    private func layoutGutter() {
        guard let metrics else { return }
        let digits = CGFloat(max(2, String(text.lineStarts.count).count)) * metrics.digitWidth
        text.configure(digits: lineNumbers ? digits : nil, rowHeight: metrics.rowHeight, lineHeight: metrics.lineHeight, wrap: wrap)
    }

    // MARK: Editing

    func undoManager(for view: NSTextView) -> UndoManager? { undo }

    func textView(_ textView: NSTextView, shouldChangeTypingAttributes old: [String: Any],
                  toAttributes new: [NSAttributedString.Key: Any]) -> [NSAttributedString.Key: Any] { base }

    func textDidChange(_ notification: Notification) {
        if let storage = text.textStorage { edit.edited(storage.mutableString) }
        layoutGutter()
        colour(whole: false)
        text.updateCurrentLine()
    }

    func textViewDidChangeSelection(_ notification: Notification) { text.updateCurrentLine() }

    /// The line starts follow each edit, undo's too, without reading the whole text again.
    nonisolated func textStorage(_ storage: NSTextStorage, didProcessEditing mask: NSTextStorageEditActions, range: NSRange,
                                 changeInLength delta: Int) {
        guard mask.contains(.editedCharacters) else { return }
        MainActor.assumeIsolated {
            guard let string = text.textStorage?.mutableString else { return }
            tracking.edited(range, delta: delta, in: string)
            text.lineStarts = tracking.lineStarts
        }
    }

    /// One change by the editor itself (Return, Tab, a paste), undone as one.
    func apply(_ change: FileTextChange) {
        guard text.shouldChangeText(in: change.range, replacementString: change.text) else { return }
        text.textStorage?.replaceCharacters(in: change.range, with: NSAttributedString(string: change.text, attributes: base))
        text.didChangeText()
        text.setSelectedRange(change.selection)
        text.scrollRangeToVisible(change.selection)
    }

    // MARK: Colours and find

    private func colour(whole: Bool) {
        scan?.cancel()
        let length = text.textStorage?.length ?? 0
        guard language != "text", length <= SyntaxScanner.limit else { return paint([], whole: whole) }
        let code = text.string
        if whole || length <= Self.quick {
            return paint(SyntaxScanner.tokens(code, language: language, profile: .desktop), whole: whole)
        }
        // Find's marks at once; the colours the typing moved stay on their text meanwhile.
        if !query.isEmpty { findMatches() }
        scan = Task { [weak self, language] in
            do { try await System.sleep(for: .milliseconds(80), "files.editor-colours") } catch { return }
            let tokens = await Self.tokens(code, language: language)
            guard !Task.isCancelled, let self else { return }
            paint(tokens, whole: false)
        }
    }

    @concurrent nonisolated private static func tokens(_ code: String, language: String) async -> [SyntaxScanner.Token] {
        SyntaxScanner.tokens(code, language: language, profile: .desktop)
    }

    private func paint(_ tokens: [SyntaxScanner.Token], whole: Bool) {
        guard let layout = text.layoutManager, let theme else { return }
        self.tokens = tokens
        // Find's marks lie over the colours: with them, or once they go, everything is painted again.
        let change = tracking.paint(tokens, whole: whole || marked || !query.isEmpty)
        if change.range.length > 0 {
            layout.removeTemporaryAttribute(.foregroundColor, forCharacterRange: change.range)
            if marked { layout.removeTemporaryAttribute(.backgroundColor, forCharacterRange: change.range) }
        }
        let colours = Self.colours(theme)
        for token in change.tokens {
            if let colour = colours[token.role] { layout.addTemporaryAttribute(.foregroundColor, value: colour, forCharacterRange: token.range) }
        }
        marked = false
        if !query.isEmpty { mark(theme) }
    }

    private static func colours(_ theme: ChatTheme) -> [SyntaxScanner.Role: NSColor] {
        // The preview's own (`SyntaxHighlight.tokens`).
        [.keyword: NSColor(theme.keyword), .call: NSColor(theme.blue), .type: NSColor(theme.blue), .hunk: NSColor(theme.blue),
         .string: NSColor(theme.string), .number: NSColor(theme.number), .comment: NSColor(theme.comment),
         .added: NSColor(theme.green), .removed: NSColor(theme.red)]
    }

    private func findMatches() { matches = FileTextLines.matches(of: query, in: text.string) }

    private func mark(_ theme: ChatTheme) {
        guard let layout = text.layoutManager else { return }
        findMatches()
        let yellow = NSColor(theme.yellow), length = (text.string as NSString).length
        for (index, range) in matches.enumerated() where NSMaxRange(range) <= length {
            let strong = index == current
            layout.addTemporaryAttributes([.backgroundColor: strong ? yellow : yellow.withAlphaComponent(0.35),
                                           .foregroundColor: strong ? NSColor(theme.terminal) : NSColor(theme.ink)],
                                          forCharacterRange: range)
        }
        marked = !matches.isEmpty
    }

    /// Find's field: marks `query`, brings match `current` into view when `step` moved on; how many there are.
    func find(_ query: String, current: Int, step: Int) -> Int {
        if query != self.query || current != self.current {
            self.query = query
            self.current = current
            paint(tokens, whole: true)
            if query.isEmpty { matches = [] }
        }
        if step != scrolledStep {
            scrolledStep = step
            if matches.indices.contains(current) {
                text.scrollRangeToVisible(matches[current])
                text.setSelectedRange(matches[current])
            }
        }
        return matches.count
    }
}

/// `FileTextView` that can be typed in: Return keeps the indentation, Tab and Shift-Tab step the file's own, a paste is
/// plain text with plain newlines, and the caret's line is washed.
final class FileEditorTextView: FileTextView {
    weak var editor: FileEditor?
    /// One level of the file's indentation (`FileIndent.unit`).
    var indent = "    "
    var lineColor = NSColor.clear
    var save: () -> Void = {}
    var finish: () -> Void = {}
    private var currentRect: NSRect?

    private var contents: NSString { textStorage?.mutableString ?? "" }

    override func insertNewline(_ sender: Any?) {
        editor?.apply(FileIndent.newline(in: contents, selection: selectedRange()))
    }

    override func insertTab(_ sender: Any?) {
        editor?.apply(FileIndent.indent(in: contents, selection: selectedRange(), unit: indent))
    }

    override func insertBacktab(_ sender: Any?) {
        if let change = FileIndent.outdent(in: contents, selection: selectedRange(), unit: indent) { editor?.apply(change) }
    }

    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] { [.string] }

    override func readSelection(from pboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        guard type == .string, let string = pboard.string(forType: .string) else { return false }
        let pasted = FileIndent.pasted(string), selection = rangeForUserTextChange
        guard selection.location != NSNotFound else { return false }
        editor?.apply(.init(range: selection, text: pasted,
                            selection: NSRange(location: selection.location + pasted.utf16.count, length: 0)))
        return true
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self,
              event.modifierFlags.intersection([.command, .option, .control, .shift]) == .command else {
            return super.performKeyEquivalent(with: event)
        }
        switch event.charactersIgnoringModifiers {
        case "s": save()
        case "e": finish()
        default: return super.performKeyEquivalent(with: event)
        }
        return true
    }

    /// Esc closes find; it never leaves the editor, nor opens AppKit's completions.
    override func cancelOperation(_ sender: Any?) { _ = escape() }
    override func complete(_ sender: Any?) {}

    // MARK: The caret's line

    func updateCurrentLine() {
        let line = Self.line(of: selectedRange().location, in: lineStarts)
        let rect = currentLineRect()
        guard line != currentLine || rect != currentRect else { return }
        for old in [currentRect, rect] { if let old { setNeedsDisplay(old.insetBy(dx: 0, dy: -1)) } }
        currentLine = line
        currentRect = rect
    }

    /// The caret's line across the view, every row it wraps onto.
    private func currentLineRect() -> NSRect? {
        guard let layout = layoutManager else { return nil }
        let string = contents, location = min(selectedRange().location, string.length)
        let line = string.lineRange(for: NSRange(location: location, length: 0))
        var rect: NSRect
        if line.length == 0 {
            layout.ensureLayout(forCharacterRange: NSRange(location: max(0, location - 1), length: min(1, location)))
            rect = layout.extraLineFragmentRect
        } else {
            let glyphs = layout.glyphRange(forCharacterRange: line, actualCharacterRange: nil)
            guard glyphs.length > 0 else { return nil }
            rect = layout.lineFragmentRect(forGlyphAt: glyphs.location, effectiveRange: nil)
            rect = rect.union(layout.lineFragmentRect(forGlyphAt: NSMaxRange(glyphs) - 1, effectiveRange: nil))
        }
        // An empty file has no fragment yet: its one line is where the first will be.
        if rect.height == 0 { rect.size.height = rowHeight }
        return NSRect(x: 0, y: rect.minY + textContainerOrigin.y, width: bounds.width, height: rect.height)
    }

    override func drawBackground(in rect: NSRect) {
        if let line = currentLineRect(), line.intersects(rect) {
            lineColor.setFill()
            line.intersection(rect).fill()
        }
        super.drawBackground(in: rect)
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        updateCurrentLine()
    }
}

/// The editor in the preview's place: hosts `FileEditor`'s own scroll view, which outlives this one.
struct FileEditorView: NSViewRepresentable {
    let session: FilesSession
    let editor: FileEditor
    let theme: ChatTheme
    let wrap: Bool
    let lineNumbers: Bool
    /// Read here, so a text read again from disk reaches the view.
    let generation: Int
    let find: FilePreviewFind
    let query: String
    let current: Int
    let step: Int
    var focusChanged: (Bool) -> Void = { _ in }
    /// The pane asks for the keyboard (find closing).
    var wantsFocus = false
    var escape: () -> Bool = { false }

    final class Host: NSView {
        weak var editor: FileEditor?
        /// The editor takes the keyboard once, as it appears in the window.
        var focused = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            takeFocus()
        }

        func takeFocus() {
            guard !focused, let text = editor?.text, window != nil, text.window === window else { return }
            focused = true
            DispatchQueue.main.async { [weak text] in
                if let text, let window = text.window, window.firstResponder !== text { window.makeFirstResponder(text) }
            }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: Host, context: Context) -> CGSize? {
        proposal.replacingUnspecifiedDimensions(by: CGSize(width: 100, height: 100))
    }

    func makeNSView(context: Context) -> Host { Host() }

    func updateNSView(_ host: Host, context: Context) {
        if editor.scroll.superview !== host {
            // The tab's new view can appear before its old one goes: the last to update shows it.
            editor.scroll.frame = host.bounds
            editor.scroll.autoresizingMask = [.width, .height]
            host.addSubview(editor.scroll)
            host.editor = editor
        }
        editor.text.focusChanged = focusChanged
        editor.text.escape = escape
        editor.text.save = { [weak session] in session?.saveEdit() }
        editor.text.finish = { [weak session] in session?.finishEdit() }
        editor.show(theme: theme, metrics: FilePreviewMetrics.metrics(theme.typography), wrap: wrap, lineNumbers: lineNumbers)
        let count = editor.find(query, current: current, step: step)
        if find.total != count || (find.current >= count && find.current != 0) {
            DispatchQueue.main.async { [find] in
                if find.total != count { find.total = count }
                if find.current >= count, find.current != 0 { find.current = 0 }
            }
        }
        host.takeFocus()
        if wantsFocus, let window = editor.text.window, window.firstResponder !== editor.text {
            DispatchQueue.main.async { [weak text = editor.text] in
                if let text, let window = text.window, window.firstResponder !== text { window.makeFirstResponder(text) }
            }
        }
    }
}

/// One line under the header, over the text: what happened to the edited file, and what to do about it.
struct FileEditNotice: View {
    @Environment(\.appTypography) private var typography
    @Environment(\.chatTheme) private var theme
    let session: FilesSession
    let edit: FileEdit

    var body: some View {
        let palette = Chrome.content
        if let notice = shown {
            HStack(spacing: 8) {
                Image(systemName: notice.symbol).font(.system(size: 11, weight: .medium)).foregroundStyle(palette.warning)
                    .accessibilityHidden(true)
                Text(notice.text).foregroundStyle(theme.ink).lineLimit(1).truncationMode(.tail).help(notice.text)
                    .accessibilityIdentifier("file-edit-notice")
                Spacer(minLength: 8)
                ForEach(notice.actions, id: \.title) { action in
                    Button(action.title, action: action.run)
                        .buttonStyle(FilePreviewButtonStyle())
                        .accessibilityIdentifier("file-edit-" + action.title.lowercased().replacingOccurrences(of: " ", with: "-"))
                }
            }
            .font(typography, .body)
            .padding(.leading, 14).padding(.trailing, 10)
            .frame(minHeight: 36)
            .background(palette.warning.opacity(0.1))
            .overlay(alignment: .bottom) { Rectangle().fill(theme.border).frame(height: 1) }
        }
    }

    private struct Action { let title: String; let run: () -> Void }
    private struct Shown { let symbol: String; let text: String; var actions: [Action] = [] }

    private var shown: Shown? {
        let keep = Action(title: "Keep Mine") { edit.keepMine() }
        switch edit.notice {
        case .changed:
            return Shown(symbol: "exclamationmark.triangle", text: "Changed on disk",
                         actions: [Action(title: "Reload") { Task { await edit.reload() } }, keep])
        case .removed:
            return Shown(symbol: "exclamationmark.triangle", text: "Not on disk any more", actions: [keep])
        case .failed(let message):
            return Shown(symbol: "exclamationmark.triangle", text: "Not saved: \(message)",
                         actions: edit.savable && session.editConnected ? [Action(title: "Try Again") { session.saveEdit() }] : [])
        case nil:
            guard edit.dirty, !session.editConnected else { return nil }
            if session.source != nil {
                return Shown(symbol: "nosign", text: "Edit and copy in files is off for \(session.hostLabel ?? "this host")")
            }
            return Shown(symbol: "wifi.slash", text: "\(session.hostLabel ?? "The host") is not connected. Save when it is back.")
        }
    }
}

/// The questions an edit asks over the files view: unsaved edits about to be left, and a file that cannot be edited.
struct FileEditPrompts: ViewModifier {
    let session: FilesSession

    func body(content: Content) -> some View {
        content
            .alert("Save changes to “\(session.leaving?.name ?? "")”?",
                   isPresented: Binding(get: { session.leaving != nil }, set: { if !$0 { session.answerLeave(.cancel) } })) {
                if session.leaving?.savable == true {
                    Button("Save") { session.answerLeave(.save) }.keyboardShortcut(.defaultAction)
                }
                Button("Don’t Save", role: .destructive) { session.answerLeave(.discard) }
                Button("Cancel", role: .cancel) { session.answerLeave(.cancel) }
            } message: {
                Text("Your edits are lost if you don’t save them.")
            }
            .alert("The file cannot be edited",
                   isPresented: Binding(get: { session.editProblem != nil }, set: { if !$0 { session.editProblem = nil } })) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(session.editProblem ?? "")
            }
    }
}
