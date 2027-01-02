import DispatchCore
import AppKit
import SwiftUI

/// An opened step's command and what it printed, in one block as in a terminal: the command wraps, so all of it reads
/// without scrolling, and the output scrolls sideways, as its columns need. Either half stands alone too. Closed, a long
/// output shows its first lines, a failed command's its last ones.
struct ChatCommandBlock: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.chatSearchQuery) private var query
    var command: String?
    var output: (text: String, language: String)?
    var failed = false
    @State private var commandOpen = false
    @State private var outputOpen = false
    /// As many lines as `ChatCodeBlock` shows closed.
    private var limit: Int { max(1, Int((320 - 24) / max(1, theme.typography.codeDetailLineHeight))) }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let command { commandHalf(command) }
            if command != nil, output != nil { Rectangle().fill(theme.border).frame(height: 1) }
            if let output { outputHalf(output.text, language: output.language) }
        }.background(theme.terminal, in: RoundedRectangle(cornerRadius: 6))
            .clipShape(RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(theme.border))
    }

    private func commandHalf(_ command: String) -> some View {
        let closed = ToolExcerpt(command: command, limit: limit)
        let shown = commandOpen ? ToolExcerpt(command: command, limit: nil) : closed
        return HStack(alignment: .top, spacing: 8) {
            Text("$").foregroundStyle(theme.muted).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 6) {
                Text(ChatSearchHighlight.text(SyntaxHighlight.text(shown.text, language: "shell", theme: theme), query: query, theme: theme))
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("tool-command")
                if closed.hidden > 0 {
                    toggle(commandOpen ? "Show Less" : closed.lines > 1 ? "Show All \(closed.lines) Lines" : "Show Whole Command",
                           $commandOpen, identifier: "tool-command-show-all")
                }
                if shown.shortened, closed.hidden == 0 || commandOpen { shortened }
            }.frame(maxWidth: .infinity, alignment: .leading)
            copy(command, label: "Copy Command")
        }.font(theme.typography.codeDetail).padding(.horizontal, 12).padding(.vertical, 10)
            .background(theme.window)
    }

    private func outputHalf(_ text: String, language: String) -> some View {
        let closed = ToolExcerpt(text, limit: limit, tail: failed)
        let shown = outputOpen ? ToolExcerpt(text, limit: nil, tail: failed) : closed
        let rows = CGFloat(shown.text.components(separatedBy: "\n").count)
        let scroller = NSScroller.preferredScrollerStyle == .legacy ? NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy) : 0
        return VStack(alignment: .leading, spacing: 0) {
            if failed { outputToggle(closed).padding(.top, 8) }
            HStack(alignment: .top, spacing: 0) {
                // The height is known from the lines, so resizing only lays out the text that is there.
                ScrollView(.horizontal) {
                    Text(ChatSearchHighlight.text(SyntaxHighlight.text(shown.text.isEmpty ? " " : shown.text, language: language, theme: theme),
                                                  query: query, theme: theme))
                        .textSelection(.enabled).fixedSize(horizontal: true, vertical: true)
                        .font(theme.typography.codeDetail)
                        .padding(.leading, 12).padding(.trailing, 8).padding(.vertical, 10)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .frame(height: rows * theme.typography.codeDetailLineHeight + 20 + scroller, alignment: .top)
                .modifier(ChatCodeEdge(active: true))
                copy(text, label: "Copy full tool output").padding(.top, 10).padding(.trailing, 12)
            }
            if !failed { outputToggle(closed).padding(.bottom, 8) }
            if shown.shortened, closed.hidden == 0 || outputOpen { shortened.padding(.horizontal, 12).padding(.bottom, 8) }
        }
    }

    @ViewBuilder private func outputToggle(_ closed: ToolExcerpt) -> some View {
        if closed.hidden > 0 {
            let more = failed ? "Show \(closed.hidden) Earlier \(closed.hidden == 1 ? "Line" : "Lines")" : "Show All \(closed.lines) Lines"
            toggle(outputOpen ? "Show Less" : more, $outputOpen, identifier: "code-block-show-all").padding(.horizontal, 12)
        }
    }

    private func toggle(_ title: String, _ open: Binding<Bool>, identifier: String) -> some View {
        Button(title) { open.wrappedValue.toggle() }
            .buttonStyle(.plain).font(theme.typography.detail).foregroundStyle(theme.blue).accessibilityIdentifier(identifier)
    }

    private var shortened: some View {
        Text(TextRendering.shortenedNote).font(theme.typography.detail).foregroundStyle(theme.muted)
    }

    private func copy(_ text: String, label: String) -> some View {
        Button {
            NSPasteboard.general.clearContents(); NSPasteboard.general.setString(text, forType: .string)
        } label: { Image(systemName: "doc.on.doc").contentShape(Rectangle()) }
            .buttonStyle(.plain).font(theme.typography.detail).foregroundStyle(theme.muted).help(label).accessibilityLabel(label)
    }
}

/// Fades a sideways-scrolling block's right edge while its lines go on past it, so a cut line does not read as its end.
struct ChatCodeEdge: ViewModifier {
    @Environment(\.chatTheme) private var theme
    let active: Bool
    @State private var more = false
    func body(content: Content) -> some View {
        if active, #available(macOS 15, *) {
            content.onScrollGeometryChange(for: Bool.self) {
                $0.contentOffset.x + $0.containerSize.width < $0.contentSize.width - 1
            } action: { _, value in more = value }
                .overlay(alignment: .trailing) {
                    if more {
                        LinearGradient(colors: [theme.terminal.opacity(0), theme.terminal], startPoint: .leading, endPoint: .trailing)
                            .frame(width: 28).allowsHitTesting(false)
                    }
                }
        } else { content }
    }
}

/// An output of several parts, or in Markdown: each as it is, under one Copy for all.
struct ChatToolOutput: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.chatSearchQuery) private var query
    let output: String
    let blocks: [ToolOutput.Block]
    // Bound the whole preview, not each item: a tool can emit thousands of
    // small content blocks as well as one very large string.
    private var preview: (blocks: [ToolOutput.Block], truncated: Bool) {
        var remaining = 32_768
        var visible: [ToolOutput.Block] = []
        for block in blocks.prefix(40) {
            let bounded = TextRendering.prefix(block.text, scalars: remaining)
            visible.append(.init(kind: block.kind, text: bounded.text))
            remaining -= bounded.text.unicodeScalars.count
            if bounded.truncated || remaining == 0 { return (visible, true) }
        }
        return (visible, visible.count < blocks.count)
    }
    var body: some View {
        let preview = preview
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Output").foregroundStyle(theme.muted)
                Spacer()
                Button("Copy") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(output, forType: .string)
                }.buttonStyle(.plain).accessibilityLabel("Copy full tool output")
            }.font(theme.typography.detail)
            ForEach(Array(preview.blocks.enumerated()), id: \.offset) { _, block in
                switch block.kind {
                case .code(let language): ChatCodeBlock(code: block.text, language: language, fades: true)
                case .markdown: ChatMarkdown(text: block.text)
                case .attachment:
                    Text(ChatSearchHighlight.text(AttributedString(TextRendering.visible(block.text)), query: query, theme: theme))
                        .font(theme.typography.detail).foregroundStyle(theme.muted).textSelection(.enabled)
                }
            }
            if preview.truncated {
                Text(TextRendering.shortenedNote)
                    .font(theme.typography.detail).foregroundStyle(theme.muted)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}
