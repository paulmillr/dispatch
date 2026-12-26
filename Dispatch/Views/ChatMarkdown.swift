import DispatchCore
import SwiftUI

enum ChatSearchHighlight: EnvironmentKey {
    static let defaultValue = ""
    static func text(_ value: AttributedString, query: String, theme: ChatTheme) -> AttributedString {
        guard !query.isEmpty else { return value }
        var result = value
        let plain = String(value.characters)
        var start = plain.startIndex
        while start < plain.endIndex,
              let range = plain.range(of: query, options: .caseInsensitive, range: start..<plain.endIndex) {
            if let span = Range(range, in: result) {
                result[span].backgroundColor = theme.yellow
                result[span].foregroundColor = theme.terminal
            }
            start = range.upperBound
        }
        return result
    }
}

extension EnvironmentValues {
    var chatSearchQuery: String {
        get { self[ChatSearchHighlight.self] }
        set { self[ChatSearchHighlight.self] = newValue }
    }
}

struct ChatMarkdown: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.chatSearchQuery) private var query
    let text: String
    var fillWidth = true
    /// Default text color; selectable text on macOS 26 ignores foregroundStyle.
    var color: Color?
    /// A live reply typing out (`ChatTypingReveal`): its safe part shows, cut where the reveal is, with the caret.
    var typing: ChatTypingReveal?
    @State private var fileLink: ChatFileLink?
    @State private var selection = ChatMessageSelection()
    var body: some View {
        // Typing: the part of the text that can show, parsed as the whole will be, and how far it has typed.
        let layout = typing?.layout
        let frame = typing?.current
        let rendered = ChatMarkdownCache.document(layout?.source ?? text)
        let count = frame.map { layout?.visibleBlocks($0.shown) ?? 0 } ?? rendered.blocks.count
        VStack(alignment: .leading, spacing: 10) {
            if let frame, frame.shown == 0 {
                ChatTypingCaretLine(caret: frame.caret, color: theme.accent).font(theme.typography.body)
            }
            ForEach(Array(rendered.blocks.prefix(count).enumerated()), id: \.offset) { index, block in
                let cut = layout.flatMap { layout in frame.flatMap { layout.cut(block: index, frame: $0) } }
                switch block.kind {
                case .code(let language):
                    ChatCodeBlock(code: cut.map { ChatTypingLayout.lines(block.text).prefix($0.shown).joined(separator: "\n") } ?? block.text,
                                  language: language)
                case .heading(let level):
                    inline(block.text, cut: cut).font(theme.typography.font(offset: level == 1 ? 7.5 : (level == 2 ? 3.5 : 1), weight: .semibold))
                        .padding(.top, 6).accessibilityAddTraits(.isHeader)
                case .list(let marker, let depth):
                    // The marker on the item's first baseline, over the text rather than beside it: the line the text is
                    // set on stays where the paragraphs' are, though the marker's own font's line is taller (Latin Modern).
                    inline(block.text, cut: cut).frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(alignment: Alignment(horizontal: .leading, vertical: .firstTextBaseline)) {
                            Text(marker).foregroundStyle(theme.muted).fixedSize()
                                .alignmentGuide(.leading) { $0[.trailing] + 8 }
                        }
                        .padding(.leading, CGFloat(depth) * 14 + 22)
                case .quote:
                    HStack(spacing: 10) {
                        Rectangle().fill(theme.muted.opacity(0.5)).frame(width: 2)
                        inline(block.text, color: theme.muted, cut: cut)
                    }.fixedSize(horizontal: false, vertical: true)
                case .rule: Divider().padding(.vertical, 4)
                case .table(let all):
                    let rows = cut.map { Array(all.prefix($0.shown)) } ?? all
                    ChatMarkdownTable(rows: rows) { cell in inline(cell, wordWidth: true) }
                case .paragraph: inline(block.text, cut: cut)
                }
            }
            if rendered.truncated {
                Text("Long reply shortened")
                    .font(theme.typography.detail).foregroundStyle(theme.muted)
            }
        }.frame(maxWidth: fillWidth ? .infinity : nil, alignment: .leading)
            .chatMarkdownLinks(fileLink: $fileLink)
    }
    /// `wordWidth`: a table cell, whose narrowest width is its longest word (`ChatSelectableText.wordWidth`).
    @ViewBuilder private func inline(_ text: String, color: Color? = nil, cut: ChatTypingCut? = nil, wordWidth: Bool = false) -> some View {
        if #available(macOS 26, *) {
            let value = attributed(text, color: color)
            let typed = cut.map { $0.apply(to: value, color: theme.accent) }
            ChatSelectableText(value: typed?.value ?? value, selection: selection, source: self.text, caret: typed?.caret,
                               wordWidth: wordWidth)
                .modifier(ChatSelectableBaseline())
        } else {
            Text(cut.map { $0.apply(to: attributed(text, color: color), color: theme.accent).value } ?? attributed(text, color: color))
                .textSelection(.enabled).lineSpacing(theme.typography.naturalLineSpacing).tint(theme.blue)
                .modifier(ChatMessageMenuFallback())
        }
    }

    private func attributed(_ text: String, color: Color?) -> AttributedString {
        Self.styledInline(text, color: color ?? self.color, theme: theme, query: query, styleMath: true, codeOffset: 0)
    }

    static func styledInline(_ text: String, color: Color?, theme: ChatTheme, query: String,
                             styleMath: Bool, codeOffset: CGFloat) -> AttributedString {
        var value = ChatMarkdownCache.inline(text)
        if let color { value.foregroundColor = color }
        for run in value.runs where run.link != nil {
            value[run.range].foregroundColor = theme.blue
            value[run.range].underlineStyle = .single
        }
        if styleMath {
            // Math (`ChatInlineMath`) in italic: the emphasis the text view draws in the chat font's own italic.
            let math = value.runs.compactMap { run in run[ChatMathAttribute.self] == true ? (run.range, run.inlinePresentationIntent) : nil }
            for (range, intent) in math { value[range].inlinePresentationIntent = (intent ?? []).union(.emphasized) }
        }
        for run in value.runs where run.inlinePresentationIntent?.contains(.code) == true {
            value[run.range].foregroundColor = theme.blue
            value[run.range].backgroundColor = theme.ink.opacity(0.05)
            value[run.range].font = theme.typography.codeFont(offset: codeOffset)
        }
        return ChatSearchHighlight.text(value, query: query, theme: theme)
    }

    static func safeInlineMarkdown(_ text: String) -> AttributedString {
        ChatMarkdownPolicy.inline(text, allowingAdditionalLink: { ChatFileLink($0) != nil })
    }
}

struct ChatMarkdownTable<Cell: View>: View {
    @Environment(\.chatTheme) private var theme
    let rows: [[String]]
    @ViewBuilder let cell: (String) -> Cell

    var body: some View {
        let columns = rows.map(\.count).max() ?? 0
        // Columns fit the message's width and their cells wrap (`ChatTableLayout`); a short row gets empty cells.
        ChatTableLayout(columns: columns) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                ForEach(0..<columns, id: \.self) { column in
                    cell(column < row.count ? row[column] : "")
                        .fontWeight(index == 0 ? .semibold : .regular)
                }
                if index < rows.count - 1 { Divider().opacity(index == 0 ? 1 : 0.45) }
            }
        }.padding(12).frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.sidebar, in: RoundedRectangle(cornerRadius: 6))
    }
}

extension View {
    func chatMarkdownLinks(fileLink: Binding<ChatFileLink?>) -> some View {
        environment(\.openURL, OpenURLAction { url in
            if let link = ChatFileLink(url) { fileLink.wrappedValue = link; return .handled }
            return ChatMarkdownPolicy.isWebLink(url) ? .systemAction : .discarded
        })
        .sheet(item: fileLink) { ChatFileLinkPreview(link: $0) }
    }
}

/// A message's parsed blocks and each block's inline markdown, by text. A message's view parses again whenever it
/// mounts (a lazy row scrolled back into view, a pane switched back to Chat) and whenever its body runs; Foundation's
/// markdown parser per block was most of that. Pure functions of the text, so bounded and dropped wholesale when full.
@MainActor enum ChatMarkdownCache {
    struct Document {
        let blocks: [ChatMarkdownBlock]
        let truncated: Bool
    }
    private static var documents = ChatTextCache<String, Document>(limit: .init(count: documentLimit.count, bytes: documentLimit.bytes))
    private static var inlines = ChatTextCache<String, AttributedString>(limit: .init(count: inlineLimit.count, bytes: inlineLimit.bytes))
    /// Latest incremental parse, allowing growing streaming replies to reuse sealed blocks in O(tail) time.
    private static var lastIncremental: IncrementalMarkdownDocument?
    /// Parses done, for tests.
    private(set) static var documentParses = 0
    private(set) static var inlineParses = 0
    /// Longer texts are parsed each time rather than kept: at most about 8 MB of messages and 8 MB of blocks.
    static let documentLimit = ChatMarkdownCacheBounds.document
    static let inlineLimit = ChatMarkdownCacheBounds.inline

    static func document(_ text: String) -> Document {
        if let cached = documents[text] { return cached }
        documentParses += 1
        let parsed = IncrementalMarkdownDocument.parse(text, previous: lastIncremental)
        lastIncremental = parsed
        let document = Document(blocks: parsed.blocks, truncated: parsed.truncated)
        documents.insert(document, for: text, source: text)
        return document
    }

    static func inline(_ text: String) -> AttributedString {
        if let cached = inlines[text] { return cached }
        inlineParses += 1
        let value = ChatMarkdown.safeInlineMarkdown(text)
        inlines.insert(value, for: text, source: text)
        return value
    }
}

@MainActor enum ChatTextStorageEdit {
    /// Edits only what follows the characters the shown text shares with the new one, when those keep their
    /// attributes too (a streamed block growing at its end); otherwise replaces it all. One comparison of the shared
    /// part in Foundation: walking its runs bridged every run's attributes to Swift, which cost more than the edit.
    static func replace(_ storage: NSTextStorage, with text: NSAttributedString) {
        let old = storage.string as NSString, new = text.string as NSString
        let shared = min(old.length, new.length)
        var prefix = 0
        while prefix < shared, old.character(at: prefix) == new.character(at: prefix) { prefix += 1 }
        var start = 0
        if prefix > 0 {
            let range = NSRange(location: 0, length: prefix)
            if storage.attributedSubstring(from: range).isEqual(to: text.attributedSubstring(from: range)) { start = prefix }
        }
        guard start < old.length || start < new.length else { return }
        storage.beginEditing()
        storage.replaceCharacters(in: NSRange(location: start, length: old.length - start),
                                  with: text.attributedSubstring(from: NSRange(location: start, length: new.length - start)))
        storage.endEditing()
    }
}

/// What message text views cost, for tests: views made, texts built, sizes measured.
@MainActor enum ChatTextMetrics {
    static var views = 0
    static var builds = 0
    static var measures = 0
}

/// One message text view's own builds and measures, so a test counts its window's views rather than every transcript
/// alive in the process.
@MainActor protocol ChatTextCounting: AnyObject {
    var builds: Int { get }
    var measures: Int { get }
}

/// The native text view reports no text baselines, so baseline-aligned stacks (the radio log's columns) would fall back
/// to its bottom edge. Its first line sits at the top with no inset, on a fixed line (`ChatTypography.lineHeight(for:)`),
/// so TextKit 1 draws the first baseline the font's descent above the line's bottom, rounded to a whole point.
/// Files' rendered Markdown sets its text the same way (`FileMarkdownView`).
@available(macOS 26, *)
struct ChatSelectableBaseline: ViewModifier {
    // The keys it reads, not the whole environment: any environment change would run it again for every block.
    @Environment(\.font) private var font
    @Environment(\.chatTheme) private var theme
    @Environment(\.fontResolutionContext) private var fontContext
    func body(content: Content) -> some View {
        let font = (font ?? theme.typography.body).resolve(in: fontContext).ctFont
        let baseline = (theme.typography.lineHeight(for: font) - CTFontGetDescent(font)).rounded()
        content.alignmentGuide(.firstTextBaseline) { _ in baseline }
    }
}

// macOS 26's SwiftUI selection overlay can loop between clipping and wrapping
// when accessibility inspects an offscreen LazyVStack row. Keep native selection
// without that overlay; Font.resolve preserves the inherited SwiftUI typography.
@available(macOS 26, *)
struct ChatSelectableText: NSViewRepresentable {
    // The keys the text is built from, not the whole environment (`\.self`): with that, every environment change
    // anywhere above a transcript rebuilt and measured every block of every mounted message.
    @Environment(\.chatTheme) private var theme
    @Environment(\.font) private var font
    @Environment(\.fontResolutionContext) private var fontContext
    @Environment(\.openURL) private var openURL
    @Environment(\.chatMessageMenu) private var messageMenu
    let value: AttributedString
    let selection: ChatMessageSelection
    /// The whole message's markdown, copied after Select All.
    let source: String
    /// A typing reply's caret, after the text's last character shown (`ChatTypingCut`).
    var caret: ChatTypingCaret? = nil
    /// Proposed no width, it reports its longest word's (the narrowest it gets without breaking one, `ChatTableLayout`)
    /// instead of none. Only table cells ask: stacks propose zero to every text to find how far it shrinks.
    var wordWidth = false
    func makeNSView(context: Context) -> NSTextView {
        // TextKit 1: TextKit 2 adds and moves a view per text fragment during layout, and each one
        // asks the hosting views for another constraint pass. In a long transcript inside the
        // window's nested hosting views, AppKit stopped with "repeated Update Constraints passes".
        let view = SelectableTextView(usingTextLayoutManager: false)
        // Draws a selection across blocks in the active colour in every block, not only the focused one.
        let layout = GroupSelectionLayoutManager()
        layout.owner = view
        view.textContainer?.replaceLayoutManager(layout)
        ChatTextMetrics.views += 1
        view.isEditable = false; view.isSelectable = true; view.drawsBackground = false
        view.textContainerInset = .zero; view.textContainer?.lineFragmentPadding = 0
        view.isHorizontallyResizable = false; view.isVerticallyResizable = true
        view.linkTextAttributes = [:]
        // No frame or bounds notifications: a container tracking its view's width observes them, and every text
        // view's observer made each frame change in the window search a longer list (and each text view's release
        // remove its own). SwiftUI places the view; its container follows its width in setFrameSize instead.
        view.textContainer?.widthTracksTextView = false
        view.postsFrameChangedNotifications = false
        view.postsBoundsChangedNotifications = false
        view.delegate = context.coordinator
        return view
    }
    func updateNSView(_ view: NSTextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.open = openURL
        if let view = view as? SelectableTextView {
            view.source = source
            if view.selection !== selection { view.selection = selection; selection.views.add(view) }
            view.caret = caret
            view.messageMenu = messageMenu
            view.theme = theme
        }
        let base = font ?? theme.typography.body
        let key = Coordinator.Key(value: value, lineSpacing: theme.typography.lineSpacing, ink: theme.ink, font: base, context: fontContext)
        // Built, set and measured again only when what it is built from changed.
        guard key != coordinator.key else { return }
        coordinator.key = key
        coordinator.sizes.removeAll(keepingCapacity: true)
        ChatTextMetrics.builds += 1
        (view as? SelectableTextView)?.builds += 1
        let text = NSMutableAttributedString(attributedString: NSAttributedString(value))
        // Every chat font on Source Code Pro's line at its size: switching fonts keeps the prose's pitch. A shorter face
        // gets the room above its letters, a taller one (Latin Modern) gives it up there.
        let line = theme.typography.lineHeight(for: base.resolve(in: fontContext).ctFont)
        let paragraph = NSMutableParagraphStyle(); paragraph.lineSpacing = theme.typography.lineSpacing
        paragraph.minimumLineHeight = line; paragraph.maximumLineHeight = line
        text.addAttributes([.paragraphStyle: paragraph, .foregroundColor: coordinator.color(theme.ink)],
                           range: NSRange(location: 0, length: text.length))
        var offset = 0
        // One slice over the five attributes read here: each `run.attribute` instantiates its key path again, and
        // that cost most of a streamed block's update.
        let fontKey: KeyPath<AttributeDynamicLookup, AttributeScopes.SwiftUIAttributes.FontAttribute> = \.font
        let intentKey: KeyPath<AttributeDynamicLookup, AttributeScopes.FoundationAttributes.InlinePresentationIntentAttribute> = \.inlinePresentationIntent
        let foregroundKey: KeyPath<AttributeDynamicLookup, AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute> = \.foregroundColor
        let backgroundKey: KeyPath<AttributeDynamicLookup, AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute> = \.backgroundColor
        let linkKey: KeyPath<AttributeDynamicLookup, AttributeScopes.FoundationAttributes.LinkAttribute> = \.link
        for (runFont, intent, foreground, background, link, runRange) in value.runs[fontKey, intentKey, foregroundKey, backgroundKey, linkKey] {
            let count = String(value[runRange].characters).utf16.count
            let range = NSRange(location: offset, length: count)
            var font = runFont ?? base
            if intent?.contains(.stronglyEmphasized) == true { font = font.bold() }
            if intent?.contains(.emphasized) == true { font = font.italic() }
            var resolved = font.resolve(in: fontContext).ctFont
            if intent?.contains(.emphasized) == true, let italic = ChatFontChoice.italic(for: resolved) { resolved = italic }
            if intent?.contains(.stronglyEmphasized) == true,
               let bold = ChatFontChoice.boldPostScriptName(CTFontCopyPostScriptName(resolved) as String) {
                resolved = CTFontCreateWithName(bold as CFString, CTFontGetSize(resolved), nil)
            }
            text.addAttribute(.font, value: resolved, range: range)
            if let foreground { text.addAttribute(.foregroundColor, value: coordinator.color(foreground), range: range) }
            if let background { text.addAttribute(.backgroundColor, value: coordinator.color(background), range: range) }
            if link != nil { text.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: range) }
            if intent?.contains(.strikethrough) == true { text.addAttribute(.strikethroughStyle, value: NSUnderlineStyle.single.rawValue, range: range) }
            offset += count
        }
        // Its fonts are set above. Left in, TextKit's attribute fixing derives a font from each intent again on every
        // edit, the largest part of a streamed block's update.
        text.removeAttribute(.inlinePresentationIntent, range: NSRange(location: 0, length: text.length))
        if let storage = view.textStorage { ChatTextStorageEdit.replace(storage, with: text) }
    }
    func sizeThatFits(_ proposal: ProposedViewSize, nsView view: NSTextView, context: Context) -> CGSize? {
        let proposed = proposal.width ?? .greatestFiniteMagnitude
        // SwiftUI asks several times per layout pass, and again on every pass; the text only changes in updateNSView.
        if let size = context.coordinator.sizes[proposed] { return size }
        ChatTextMetrics.measures += 1
        (view as? SelectableTextView)?.measures += 1
        let text = view.textStorage ?? view.attributedString()
        let width = proposed == 0 && wordWidth ? ceil(Self.longestWord(text)) : proposed
        let size = text.boundingRect(
            with: CGSize(width: width, height: .greatestFiniteMagnitude), options: [.usesLineFragmentOrigin, .usesFontLeading]).size
        let fitted = CGSize(width: min(width, ceil(size.width)), height: ceil(size.height))
        if context.coordinator.sizes.count >= 8 { context.coordinator.sizes.removeAll(keepingCapacity: true) }
        context.coordinator.sizes[proposed] = fitted
        return fitted
    }
    /// The width of `text`'s widest run between spaces, tabs and line breaks. TextKit breaks lines at those and at
    /// more places (after a hyphen or a slash, between CJK characters), so this is never narrower than its narrowest
    /// line without a word broken.
    static func longestWord(_ text: NSAttributedString) -> CGFloat {
        let string = text.string as NSString, breaks = CharacterSet(charactersIn: " \t\n")
        var widest: CGFloat = 0, location = 0
        while location < string.length {
            let gap = string.rangeOfCharacter(from: breaks, range: NSRange(location: location, length: string.length - location))
            let end = gap.location == NSNotFound ? string.length : gap.location
            if end > location {
                let word = text.attributedSubstring(from: NSRange(location: location, length: end - location))
                widest = max(widest, word.boundingRect(with: CGSize(width: CGFloat.greatestFiniteMagnitude, height: .greatestFiniteMagnitude),
                                                       options: [.usesLineFragmentOrigin, .usesFontLeading]).width)
            }
            location = gap.location == NSNotFound ? string.length : NSMaxRange(gap)
        }
        return widest
    }
    func makeCoordinator() -> Coordinator { Coordinator(open: openURL) }
    final class SelectableTextView: NSTextView, ChatTextCounting, ChatTypingCaretDrawing {
        weak var selection: ChatMessageSelection?
        var source = ""
        var builds = 0, measures = 0
        var caret: ChatTypingCaret? {
            didSet { if caret != oldValue { needsDisplay = true } }
        }
        var typingCaret: ChatTypingCaret? { caret }
        /// VoiceOver reads what shows, not the rest of the word laid out after it.
        override func accessibilityValue() -> String? {
            guard let caret else { return super.accessibilityValue() }
            let string = self.string as NSString
            return string.substring(to: min(caret.offset, string.length))
        }
        func typingCaretRect(after offset: Int) -> NSRect? { caretRect(after: offset) }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        /// The message's actions (`ChatMessageMenu`: Copy Message, Reply, Info, Extend or Collapse Message), then Cut, Copy and Paste for the selection
        /// and nothing else: none of the text view's own items (Look Up, Translate, Search With, Share, Font, Spelling,
        /// Substitutions, Speech, Services). Cut and Paste stay, greyed out, as the system validates them for read-only text.
        var messageMenu: ChatMessageMenu?
        var theme: ChatTheme?
        override func menu(for event: NSEvent) -> NSMenu? {
            let menu = NSMenu()
            menu.allowsContextMenuPlugIns = false
            if let message = messageMenu {
                let point = convert(event.locationInWindow, from: nil)
                menu.addItem(ChatMenuAction("Copy Message") { message.copy() })
                if let reply = message.reply { menu.addItem(ChatMenuAction("Reply", reply)) }
                if let info = message.info, let theme {
                    menu.addItem(ChatMenuAction("Info") { [weak self] in
                        guard let self, window != nil else { return }
                        ChatMessageInfoPopover.show(info, theme: theme, at: point, in: self)
                    })
                }
                if let fullWidth = message.fullWidth {
                    menu.addItem(ChatMenuAction(ChatMessageMenu.fullWidthTitle(fullWidth.on)) { fullWidth.set(!fullWidth.on) })
                }
                menu.addItem(.separator())
            }
            for (title, action) in [("Cut", #selector(NSText.cut(_:))), ("Copy", #selector(NSText.copy(_:))), ("Paste", #selector(NSText.paste(_:)))] {
                let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
                item.target = self
                menu.addItem(item)
            }
            return menu
        }
        override func draw(_ dirtyRect: NSRect) {
            super.draw(dirtyRect)
            guard let caret, caret.alpha > 0, let rect = caretRect(after: caret.offset) else { return }
            caret.color.withAlphaComponent(caret.alpha).setFill()
            rect.fill()
        }
        /// The caret's bar: 2 points wide, one cell after the character ending at UTF-16 `offset` (the start of the
        /// next line after a line break), from that line's ascender to its descender. Its trailing edge in
        /// left-to-right text: right-to-left text gets it on the same side.
        func caretRect(after offset: Int) -> NSRect? {
            guard offset > 0, let layout = layoutManager, let container = textContainer, let storage = textStorage,
                  offset <= storage.length else { return nil }
            let string = storage.string as NSString
            let last = string.rangeOfComposedCharacterSequence(at: offset - 1)
            let glyphs = layout.glyphRange(forCharacterRange: last, actualCharacterRange: nil)
            guard glyphs.length > 0 else { return nil }
            let font = storage.attribute(.font, at: last.location, effectiveRange: nil) as? NSFont ?? .systemFont(ofSize: NSFont.systemFontSize)
            var line = layout.lineFragmentRect(forGlyphAt: glyphs.location, effectiveRange: nil)
            var baseline = layout.location(forGlyphAt: glyphs.location).y
            var x = layout.boundingRect(forGlyphRange: glyphs, in: container).maxX
            if string.character(at: last.location) == 0x0A {
                if offset < storage.length {
                    let next = layout.glyphIndexForCharacter(at: offset)
                    line = layout.lineFragmentRect(forGlyphAt: next, effectiveRange: nil)
                    baseline = layout.location(forGlyphAt: next).y
                } else {
                    line = layout.extraLineFragmentRect
                }
                x = line.minX
            }
            let origin = textContainerOrigin
            return NSRect(x: (origin.x + x).rounded(), y: origin.y + line.minY + baseline - font.ascender,
                          width: 2, height: font.ascender - font.descender)
        }
        /// SwiftUI's host view around each block moves with every row above it: nothing observes its frame either.
        override func viewDidMoveToSuperview() {
            super.viewDidMoveToSuperview()
            superview?.postsFrameChangedNotifications = false
        }
        /// Its container follows its width here, as `widthTracksTextView` would through frame notifications.
        override func setFrameSize(_ size: NSSize) {
            super.setFrameSize(size)
            guard let container = textContainer else { return }
            let width = max(0, size.width - textContainerInset.width * 2)
            if container.size.width != width { container.size = NSSize(width: width, height: container.size.height) }
        }
        /// Select All spans every block of the message, not just this paragraph.
        override func selectAll(_ sender: Any?) {
            guard let selection else { return super.selectAll(sender) }
            selection.selectAll()
        }
        override func copy(_ sender: Any?) {
            guard let text = selection?.copiedText(source: source) else { return super.copy(sender) }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
        }
        /// A plain click's drag selects across the message's blocks (`ChatMessageSelection.select`), as one text would.
        /// A link's click, a double or triple click (words, lines), a Shift or Command click, and a drag of the
        /// selection itself stay the text view's.
        override func mouseDown(with event: NSEvent) {
            guard let window, selection != nil, event.clickCount == 1,
                  event.modifierFlags.intersection([.shift, .command, .control, .option]).isEmpty else { return super.mouseDown(with: event) }
            let point = convert(event.locationInWindow, from: nil)
            let index = characterIndexForInsertion(at: point)
            if let storage = textStorage, index < storage.length, storage.attribute(.link, at: index, effectiveRange: nil) != nil {
                return super.mouseDown(with: event)
            }
            if selectedRange().length > 0, NSLocationInRange(index, selectedRange()) { return super.mouseDown(with: event) }
            trackSelection(from: event) { window.nextEvent(matching: [.leftMouseDragged, .leftMouseUp]) }
        }
        /// The drag's loop, its events from `nextEvent` (tests hand their own).
        func trackSelection(from event: NSEvent, nextEvent: () -> NSEvent?) {
            guard let selection else { return }
            window?.makeFirstResponder(self)
            let anchor = characterIndexForInsertion(at: convert(event.locationInWindow, from: nil))
            selection.select(from: (self, anchor), to: (self, anchor))
            while let next = nextEvent() {
                if let target = selection.target(at: next.locationInWindow, in: window) {
                    selection.select(from: (self, anchor), to: target)
                }
                if next.type == .leftMouseUp { return }
                autoscroll(with: next)
            }
        }
        override func resignFirstResponder() -> Bool {
            let resigned = super.resignFirstResponder()
            if resigned { selection?.clear(except: nil) }
            return resigned
        }
    }
    /// A block's layout: while a drag's selection spans the message's blocks in the key window, the blocks without focus
    /// fill their part of it in the active selection colour, as the focused one does, rather than the unfocused grey.
    final class GroupSelectionLayoutManager: NSLayoutManager {
        weak var owner: SelectableTextView?
        override func fillBackgroundRectArray(_ rects: UnsafePointer<NSRect>, count: Int, forCharacterRange range: NSRange, color: NSColor) {
            // Drawing runs on the main thread, with the view.
            nonisolated(unsafe) let owner = self.owner
            let active = MainActor.assumeIsolated { () -> Bool in
                guard let owner, let window = owner.window, window.isKeyWindow, owner.selection?.spans == true,
                      window.firstResponder !== owner else { return false }
                return (window.firstResponder as? SelectableTextView)?.selection === owner.selection
                    && NSIntersectionRange(range, owner.selectedRange()).length > 0
            }
            guard active else {
                return super.fillBackgroundRectArray(rects, count: count, forCharacterRange: range, color: color)
            }
            // The rects are filled with the current fill colour; `color` only names it.
            NSColor.selectedTextBackgroundColor.setFill()
            super.fillBackgroundRectArray(rects, count: count, forCharacterRange: range, color: .selectedTextBackgroundColor)
        }
    }
    final class Coordinator: NSObject, NSTextViewDelegate {
        /// What the shown text was built from.
        struct Key: Equatable {
            let value: AttributedString
            let lineSpacing: CGFloat
            let ink: Color
            let font: Font
            let context: Font.Context
        }
        var open: OpenURLAction
        var key: Key?
        /// Measured sizes by proposed width, for the shown text.
        var sizes: [CGFloat: CGSize] = [:]
        /// The same color object for the same color, build after build: a dynamic color made again compares unequal,
        /// and `replace` would then edit the whole text.
        private var colors: [Color: NSColor] = [:]
        func color(_ color: Color) -> NSColor {
            if let made = colors[color] { return made }
            if colors.count >= 16 { colors.removeAll(keepingCapacity: true) }
            let made = NSColor(color)
            colors[color] = made
            return made
        }
        init(open: OpenURLAction) { self.open = open }
        func textViewDidChangeSelection(_ notification: Notification) {
            guard let view = notification.object as? SelectableTextView,
                  let selection = view.selection, selection.spans, !selection.applying else { return }
            selection.clear(except: view)
        }
        func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
            if let url = link as? URL { open(url) }
            return true
        }
    }
}

/// Ties the separate text views of one rendered message together so Select All
/// covers the whole message and Copy then yields its markdown source.
@MainActor final class ChatMessageSelection {
    let views = NSHashTable<NSTextView>.weakObjects()
    private(set) var isWhole = false
    /// A drag selected across more than one block (`select`).
    private(set) var isSpanning = false
    private(set) var applying = false
    /// The selection is the group's (Select All or a drag across blocks), not one view's own: it clears as a whole.
    var spans: Bool { isWhole || isSpanning }

    func selectAll() {
        applying = true; defer { applying = false }
        for view in views.allObjects { view.setSelectedRange(NSRange(location: 0, length: view.string.utf16.count)) }
        isWhole = true; isSpanning = false
    }
    /// Drops the message-wide selection; `kept` retains the user's new selection.
    func clear(except kept: NSTextView?) {
        guard spans else { return }
        isWhole = false; isSpanning = false
        applying = true; defer { applying = false }
        for view in views.allObjects where view !== kept { view.setSelectedRange(NSRange(location: 0, length: 0)) }
    }

    /// The message's blocks in `window`, in reading order: top to bottom, then left to right (a table row's cells).
    func ordered(in window: NSWindow?) -> [NSTextView] {
        views.allObjects.filter { $0.window === window && window != nil }
            .map { ($0, $0.convert($0.bounds, to: nil)) }
            .sorted { $0.1.maxY != $1.1.maxY ? $0.1.maxY > $1.1.maxY : $0.1.minX < $1.1.minX }
            .map(\.0)
    }

    /// The block and character a drag at `point` (window coordinates) reaches: the block under it; between blocks, the
    /// start of the next one (so the one above is taken whole); past the last, its end.
    func target(at point: NSPoint, in window: NSWindow?) -> (view: NSTextView, index: Int)? {
        let blocks = ordered(in: window)
        guard let last = blocks.last else { return nil }
        for view in blocks {
            let frame = view.convert(view.bounds, to: nil)
            if frame.contains(point) { return (view, view.characterIndexForInsertion(at: view.convert(point, from: nil))) }
            // Window coordinates rise upwards: a block whose bottom is below the point is the first one not wholly above it.
            if frame.minY <= point.y {
                if point.y > frame.maxY { return (view, 0) }
                // Beside it, on its lines: the nearest character.
                return (view, view.characterIndexForInsertion(at: view.convert(point, from: nil)))
            }
        }
        return (last, last.string.utf16.count)
    }

    /// Selects from `anchor` to `target` across the blocks between them, in reading order either way; every other block
    /// of the message is cleared.
    func select(from anchor: (view: NSTextView, index: Int), to target: (view: NSTextView, index: Int)) {
        let blocks = ordered(in: anchor.view.window)
        applying = true; defer { applying = false }
        isWhole = false
        guard let start = blocks.firstIndex(where: { $0 === anchor.view }), let end = blocks.firstIndex(where: { $0 === target.view }) else {
            anchor.view.setSelectedRange(NSRange(location: min(anchor.index, target.index), length: abs(anchor.index - target.index)))
            isSpanning = false
            return
        }
        let low = min(start, end), high = max(start, end)
        for (position, view) in blocks.enumerated() {
            let length = view.string.utf16.count
            let range: NSRange
            if position < low || position > high { range = NSRange(location: 0, length: 0) }
            else if start == end { range = NSRange(location: min(anchor.index, target.index), length: abs(anchor.index - target.index)) }
            else if position == low {
                let from = start < end ? anchor.index : target.index
                range = NSRange(location: from, length: length - from)
            } else if position == high {
                let to = start < end ? target.index : anchor.index
                range = NSRange(location: 0, length: to)
            } else { range = NSRange(location: 0, length: length) }
            view.setSelectedRange(range)
        }
        isSpanning = start != end
    }

    /// What Copy puts on the pasteboard for the group: after Select All the message's markdown; after a drag across
    /// blocks their selected text in reading order, a blank line between blocks; nil while one view's own selection
    /// is all there is.
    func copiedText(source: String) -> String? {
        if isWhole { return source }
        guard isSpanning, let window = views.allObjects.first(where: { $0.window != nil })?.window else { return nil }
        let parts = ordered(in: window).compactMap { view -> String? in
            let range = view.selectedRange()
            guard range.length > 0 else { return nil }
            return (view.string as NSString).substring(with: range)
        }
        return parts.joined(separator: "\n\n")
    }
}

extension ChatTypingCut {
    /// `value` cut: the shown characters as they are, the hidden ones clear (`ChatTypingLayout.hidden`), and the caret
    /// (in `color`) at the UTF-16 offset after the shown ones.
    func apply(to value: AttributedString, color: Color) -> (value: AttributedString, caret: ChatTypingCaret?) {
        let parts = ChatTypingLayout.split(value, shown: shown, hidden: hidden)
        var result = parts.shown
        result.append(ChatTypingLayout.hidden(parts.tail))
        // Without a caret (another block has it) the view still knows where its shown text ends.
        return (result, ChatTypingCaret(offset: String(parts.shown.characters).utf16.count, alpha: caret ?? 0, color: NSColor(color)))
    }
}

/// The caret a typing reply's text view draws (`ChatSelectableText`): after UTF-16 `offset`, at `alpha` (0: none, the
/// text after `offset` is still laid out undrawn).
struct ChatTypingCaret: Equatable {
    let offset: Int
    let alpha: Double
    let color: NSColor
}

/// A message text view that draws a typing reply's caret, for tests: the caret and where it draws.
@MainActor protocol ChatTypingCaretDrawing: NSTextView {
    var typingCaret: ChatTypingCaret? { get }
    func typingCaretRect(after offset: Int) -> NSRect?
}

/// A menu item that runs a closure (the message menu's items in a text view's own menu).
final class ChatMenuAction: NSMenuItem {
    private let handler: () -> Void
    init(_ title: String, _ handler: @escaping () -> Void) {
        self.handler = handler
        super.init(title: title, action: #selector(run), keyEquivalent: "")
        target = self
    }
    required init(coder: NSCoder) { fatalError("init(coder:) is not used") }
    @objc private func run() { handler() }
}

/// Before macOS 26, where messages are SwiftUI text: the message's Copy Message and Reply (Info opens from the time).
private struct ChatMessageMenuFallback: ViewModifier {
    @Environment(\.chatMessageMenu) private var menu
    func body(content: Content) -> some View {
        if let menu {
            content.contextMenu {
                Button("Copy Message") { menu.copy() }
                if let reply = menu.reply { Button("Reply", action: reply) }
                if let fullWidth = menu.fullWidth {
                    Button(ChatMessageMenu.fullWidthTitle(fullWidth.on)) { fullWidth.set(!fullWidth.on) }
                }
            }
        } else {
            content
        }
    }
}
