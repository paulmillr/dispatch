import DispatchCore
import SwiftUI
import UIKit

/// The editor's text: a TextKit 1 `UITextView` holding the file's own text, on the preview's rows and in its colours, its
/// line numbers in the margin. Nothing is corrected, capitalised or suggested; Return keeps the indentation, Tab and
/// Shift-Tab step the file's own. The colours are the storage's attributes, painted where an edit changed them
/// (`FileTextTracking`), which undo knows nothing of. Lines wrap.
final class FileEditTextView: UITextView, UITextViewDelegate, NSTextStorageDelegate {
    private let layout: FileEditLayoutManager
    /// The number and wash of an empty last line. It has no text, and iOS draws the text in tiles: one that holds only a
    /// part of that line is never drawn, so `FileEditLayoutManager` would leave half a number.
    let lastLine = UILabel()
    private let wash = UIView()
    private var marks = FileTextTracking("")
    private var language = "text"
    private var base: [NSAttributedString.Key: Any] = [:]
    private var scan: Task<Void, Never>?
    private var fontSize = 0.0
    /// One level of the file's indentation (`FileIndent.unit`).
    private(set) var indent = "    "
    /// The text changed: a key, a paste, undo.
    var changed: (NSString) -> Void = { _ in }
    var save: () -> Void = {}
    var finish: () -> Void = {}
    /// Text this long is coloured on every key; longer text once typing pauses, read off the main thread.
    private static let quick = 16_384

    init() {
        let storage = NSTextStorage()
        layout = FileEditLayoutManager()
        layout.allowsNonContiguousLayout = true
        layout.showsControlCharacters = true
        storage.addLayoutManager(layout)
        let container = NSTextContainer(size: CGSize(width: 0, height: CGFloat.greatestFiniteMagnitude))
        container.widthTracksTextView = true
        container.lineFragmentPadding = 0
        layout.addTextContainer(container)
        super.init(frame: .zero, textContainer: container)
        delegate = self
        storage.delegate = self
        backgroundColor = .clear
        tintColor = UIColor(Color.dispatchPink)
        alwaysBounceVertical = true
        keyboardDismissMode = .interactive
        allowsEditingTextAttributes = false
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        inlinePredictionType = .no
        writingToolsBehavior = .none
        dataDetectorTypes = []
        // The system's find bar (⌘F, the key row's glass).
        isFindInteractionEnabled = true
        accessibilityIdentifier = "file-editor"
        lastLine.isAccessibilityElement = false
        lastLine.textAlignment = .right
        insertSubview(lastLine, at: 0)
        wash.backgroundColor = FileEditLayoutManager.wash
        wash.isUserInteractionEnabled = false
        insertSubview(wash, at: 0)
        #if DEBUG
        // As `CodeTextView`: a pinned hardware keyboard brings no software one.
        if UserDefaults.standard.object(forKey: "DispatchHardwareKeyboard") != nil,
           UserDefaults.standard.bool(forKey: "DispatchHardwareKeyboard") { inputView = UIView(frame: .zero) }
        #endif
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    /// The file's text, from the start or read again: another history, so undo begins anew.
    func show(_ text: String, language: String) {
        let caret = selectedRange.location, offset = contentOffset
        self.language = language
        indent = FileIndent.unit(of: text)
        scan?.cancel()
        textStorage.setAttributedString(NSAttributedString(string: text, attributes: base))
        marks = FileTextTracking(textStorage.mutableString)
        undoManager?.removeAllActions()
        colour(whole: true)
        typingAttributes = base
        selectedRange = NSRange(location: min(caret, textStorage.length), length: 0)
        layoutGutter()
        if window != nil { setContentOffset(offset, animated: false) }
    }

    /// The preview's metrics at its pinched size.
    func style(size: Double, numbers: Bool) {
        guard size != fontSize || numbers != layout.numbers else { return }
        fontSize = size
        layout.numbers = numbers
        let metrics = FileCodeView.Metrics(size: size)
        let font = UIFont.monospacedSystemFont(ofSize: metrics.size, weight: .regular)
        let paragraph = NSMutableParagraphStyle()
        paragraph.minimumLineHeight = metrics.row
        paragraph.maximumLineHeight = metrics.row
        base = [.font: font, .foregroundColor: CodePalette.ink, .paragraphStyle: paragraph,
                .baselineOffset: (metrics.row - font.lineHeight) / 2]
        layout.font = font
        layout.metrics = metrics
        typingAttributes = base
        textStorage.setAttributes(base, range: NSRange(location: 0, length: textStorage.length))
        colour(whole: true)
        layoutGutter()
    }

    private func layoutGutter() {
        guard let metrics = layout.metrics else { return }
        layout.lineStarts = marks.lineStarts
        let left = metrics.edge + (layout.numbers ? metrics.gutter(lines: marks.lineStarts.count) + metrics.gap : 0)
        let inset = UIEdgeInsets(top: 8, left: left, bottom: 24, right: metrics.edge)
        if textContainerInset != inset { textContainerInset = inset }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        placeLastLine()
    }

    private func placeLastLine() {
        let line = layout.extraLineFragmentRect
        guard let metrics = layout.metrics, line.height > 0 else {
            lastLine.isHidden = true
            wash.isHidden = true
            return
        }
        let number = marks.lineStarts.count, current = number == layout.currentLine
        lastLine.isHidden = false
        lastLine.font = layout.font
        lastLine.textColor = current ? .label : CodePalette.gutter
        lastLine.text = layout.numbers ? "\(number)" : nil
        lastLine.frame = CGRect(x: 0, y: line.minY + textContainerInset.top,
                                width: max(0, textContainerInset.left - metrics.gap), height: line.height)
        // The wash runs across the view, the number ends where the others do.
        wash.isHidden = !current
        wash.frame = CGRect(x: 0, y: lastLine.frame.minY, width: bounds.width, height: line.height)
    }

    // MARK: Editing

    nonisolated func textStorage(_ textStorage: NSTextStorage, didProcessEditing mask: NSTextStorage.EditActions, range: NSRange,
                                 changeInLength delta: Int) {
        guard mask.contains(.editedCharacters) else { return }
        // UIKit edits the text view's storage on the main thread only.
        MainActor.assumeIsolated { marks.edited(range, delta: delta, in: self.textStorage.mutableString) }
    }

    func textViewDidChange(_ textView: UITextView) {
        changed(textStorage.mutableString)
        layoutGutter()
        // An input method's text is still being composed: coloured once it is in.
        if markedTextRange == nil { colour(whole: false) }
        updateCurrentLine()
    }

    func textViewDidChangeSelection(_ textView: UITextView) {
        typingAttributes = base
        updateCurrentLine()
    }

    func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        typingAttributes = base
        guard markedTextRange == nil else { return true }
        switch text {
        case "\n": apply(FileIndent.newline(in: textStorage.mutableString, selection: range))
        case "\t": apply(FileIndent.indent(in: textStorage.mutableString, selection: range, unit: indent))
        case _ where text.utf16.contains(0x0D):
            let pasted = FileIndent.pasted(text)
            apply(.init(range: range, text: pasted, selection: NSRange(location: range.location + pasted.utf16.count, length: 0)))
        default: return true
        }
        return false
    }

    /// One change by the editor itself, as typing would make it: through UITextInput, so it is one undoable step.
    func apply(_ change: FileTextChange) {
        guard let start = position(from: beginningOfDocument, offset: change.range.location),
              let end = position(from: start, offset: change.range.length), let range = textRange(from: start, to: end) else { return }
        typingAttributes = base
        replace(range, withText: change.text)
        selectedRange = change.selection
        textViewDidChange(self)
        scrollRangeToVisible(change.selection)
    }

    /// A pair around the selection, the caret left inside.
    func wrap(_ open: String, _ close: String) {
        let selection = selectedRange
        apply(.init(range: selection, text: open + textStorage.mutableString.substring(with: selection) + close,
                    selection: NSRange(location: selection.location + open.utf16.count, length: selection.length)))
    }

    func indentSelection() { apply(FileIndent.indent(in: textStorage.mutableString, selection: selectedRange, unit: indent)) }

    @objc private func outdentSelection() {
        if let change = FileIndent.outdent(in: textStorage.mutableString, selection: selectedRange, unit: indent) { apply(change) }
    }

    @objc private func saveKey() { save() }
    @objc private func finishKey() { finish() }

    override var keyCommands: [UIKeyCommand]? {
        let outdent = UIKeyCommand(input: "\t", modifierFlags: .shift, action: #selector(outdentSelection))
        outdent.wantsPriorityOverSystemBehavior = true
        return [UIKeyCommand(title: "Save", action: #selector(saveKey), input: "s", modifierFlags: .command),
                UIKeyCommand(title: "Done Editing", action: #selector(finishKey), input: "e", modifierFlags: .command), outdent]
    }

    // MARK: Colours

    private func colour(whole: Bool) {
        scan?.cancel()
        let length = textStorage.length
        guard language != "text", length <= SyntaxScanner.limit else { return paint([], whole: whole) }
        let code = textStorage.string
        if whole || length <= Self.quick {
            return paint(Self.scanned(code, language: language), whole: whole)
        }
        scan = Task { [weak self, language] in
            do { try await Task.sleep(for: .milliseconds(80)) } catch { return }
            let tokens = await Self.tokens(code, language: language)
            guard !Task.isCancelled, let self, markedTextRange == nil else { return }
            paint(tokens, whole: false)
        }
    }

    @concurrent nonisolated private static func tokens(_ code: String, language: String) async -> [SyntaxScanner.Token] {
        scanned(code, language: language)
    }

    /// Markdown and diffs by the Mac's rules, as `CodeSyntax.fileTokens`.
    nonisolated private static func scanned(_ code: String, language: String) -> [SyntaxScanner.Token] {
        SyntaxScanner.tokens(code, language: language, profile: CodeSyntax.fileProfile(language))
    }

    private func paint(_ tokens: [SyntaxScanner.Token], whole: Bool) {
        let change = marks.paint(tokens, whole: whole)
        guard change.range.length > 0 || !change.tokens.isEmpty else { return }
        textStorage.beginEditing()
        textStorage.addAttribute(.foregroundColor, value: CodePalette.ink, range: change.range)
        for token in change.tokens {
            textStorage.addAttribute(.foregroundColor, value: CodeSyntax.Role(token.role).uiColor, range: token.range)
        }
        textStorage.endEditing()
    }

    // MARK: The caret's line

    private func updateCurrentLine() {
        setNeedsLayout()
        let line = marks.line(of: selectedRange.location)
        guard line != layout.currentLine || marks.lineStarts.count != layout.lineStarts.count else { return }
        layout.lineStarts = marks.lineStarts
        layout.currentLine = line
        // The wash and the numbers are drawn behind the text: what shows is drawn again.
        layout.invalidateDisplay(forCharacterRange: NSRange(location: 0, length: textStorage.length))
        setNeedsDisplay()
    }
}

/// Draws the line numbers beside the text and the caret's line behind it; an empty last line's are `FileEditTextView`'s.
final class FileEditLayoutManager: NSLayoutManager {
    static let wash = UIColor.label.withAlphaComponent(0.06)
    var lineStarts = [0]
    var currentLine = 1
    var numbers = true
    var font = UIFont.monospacedSystemFont(ofSize: 12.5, weight: .regular)
    var metrics: FileCodeView.Metrics?

    override func drawBackground(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        guard let storage = textStorage else { return super.drawBackground(forGlyphRange: glyphsToShow, at: origin) }
        let string = storage.mutableString
        enumerateLineFragments(forGlyphRange: glyphsToShow) { rect, _, _, glyphs, _ in
            let character = self.characterIndexForGlyph(at: glyphs.location)
            let first = character == 0 || string.character(at: character - 1) == 0x0A
            // A wrapped line's later rows get no number.
            self.draw(FileEditLayoutManager.line(of: character, in: self.lineStarts), row: rect.offsetBy(dx: origin.x, dy: origin.y),
                      numbered: first)
        }
        super.drawBackground(forGlyphRange: glyphsToShow, at: origin)
    }

    private func draw(_ line: Int, row: CGRect, numbered: Bool) {
        let current = line == currentLine
        if current {
            Self.wash.setFill()
            UIRectFillUsingBlendMode(CGRect(x: 0, y: row.minY, width: row.maxX + 100, height: row.height), .normal)
        }
        guard numbers, numbered, let metrics else { return }
        let label = "\(line)" as NSString
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: current ? UIColor.label : CodePalette.gutter]
        let size = label.size(withAttributes: attributes)
        label.draw(at: CGPoint(x: row.minX - metrics.gap - size.width, y: row.minY + (row.height - size.height) / 2), withAttributes: attributes)
    }

    private static func line(of character: Int, in starts: [Int]) -> Int {
        var low = 0, high = starts.count
        while low < high {
            let middle = (low + high) / 2
            if starts[middle] > character { high = middle } else { low = middle + 1 }
        }
        return max(1, low)
    }
}
