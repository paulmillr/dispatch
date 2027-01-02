import DispatchCore
import SwiftUI

struct ChatToolCard: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.chatSearchQuery) private var query
    let item: ChatItem
    @Binding var expanded: Bool
    @MotionReduced private var reduceMotion
    let directory: String
    /// The home folder of the agent's host, for "~" in the step's folder.
    var home: String? = nil
    var requested = false
    var embedded = false
    var layouts: ChatToolLayoutCache?
    var layoutWidth: CGFloat = 0
    var live = false
    /// Its time on an opened group's timeline, shown before its status.
    var elapsed: TimeInterval? = nil
    /// An opened group's steps share one title width, so what follows each title starts at the same place.
    var titleColumn: CGFloat? = nil
    var presentation: ChatToolViewState?
    @State private var formatted: (id: UUID, value: ToolPresentation)?
    @State private var localState = ChatToolViewState()
    private var state: ChatToolViewState { presentation ?? localState }
    var body: some View {
        let cached = formatted == nil ? ToolPresentationCache.shared.cached(for: item) : nil
        let tool = formatted?.value ?? cached
        let reserved = expanded && tool == nil
            ? layouts?.height(for: item.presentationID, width: layoutWidth, typography: theme.typography,
                               raw: state.rawExpanded) : nil
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
            Button { expanded.toggle() } label: {
                header(tool)
                    .padding(.horizontal, embedded ? 0 : 12).padding(.vertical, embedded ? 3 : 7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                    .hoverFill(RoundedRectangle(cornerRadius: 5), outset: embedded ? 4 : 0)
            }.buttonStyle(.plain)
                .accessibilityIdentifier("tool-header-\(item.id)")
                .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            if expanded, let tool, tool.isPatch, tool.documents.count == 1, let document = tool.documents.first {
                CodeDocumentControls(document: document, state: state.document(document.path))
                    .padding(.trailing, embedded ? 0 : 12)
            }
            }
            if expanded, let tool {
            VStack(alignment: .leading, spacing: 10) {
                // A permission card always says where the command will run.
                if let folder = tool.folder(besides: requested ? nil : directory) {
                    Label(shortened(folder), systemImage: "folder").font(theme.typography.detail).foregroundStyle(theme.muted)
                        .textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                }
                if let state = item.patch?.state, [.interrupted, .failed, .declined].contains(state) {
                    Text("Patch " + state.rawValue).font(theme.typography.detail).foregroundStyle(theme.muted)
                }
                if let patch = item.patch, !item.completed {
                    Text(patch.state == .generating ? "Generating changes…" : "Applying changes…")
                        .font(theme.typography.detail).foregroundStyle(theme.muted)
                }
                let checklist = tool.checklist
                if let checklist { ChatChecklistView(checklist: checklist) }
                let showsInput = checklist == nil && !tool.input.isEmpty && item.patch == nil && (requested || !tool.usesRawDetails)
                let command = showsInput && tool.language == "shell" ? tool.input : nil
                // Under the command in its block, unless documents or requests stand between the two.
                let output = tool.plainOutput
                let together = command != nil && tool.requests.isEmpty && tool.documents.isEmpty
                if let command {
                    ChatCommandBlock(command: command, output: together ? output : nil, failed: tool.failed)
                } else if showsInput {
                    ChatCodeBlock(code: tool.language == "json" ? ToolPresentation.readable(tool.input) : tool.input,
                                  language: tool.language, title: "Input", fades: true)
                }
                ForEach(tool.requests) { request in
                    let operation = ToolPresentation(request)
                    if !requested, let read = operation.readCommand {
                        Label(read.summary(in: directory), systemImage: "doc.text")
                            .font(theme.typography.detail).foregroundStyle(theme.muted)
                    } else if !requested, let action = operation.commandPresentation, !action.partial {
                        let summary = operation.displaySummary(in: directory)
                        Label(action.title + (summary.isEmpty ? "" : " · " + summary), systemImage: action.symbol)
                            .font(theme.typography.detail).foregroundStyle(theme.muted)
                    } else if !operation.input.isEmpty {
                        ChatCodeBlock(code: operation.input, language: operation.language, title: "Requested command")
                    }
                    ForEach(operation.documents) { document in
                        CodeDocumentView(document: document, directory: directory,
                                         presentation: state.document("request:\(request.id):\(document.path)"), animatesChanges: live)
                    }
                }
                if tool.isOrchestration && tool.requests.isEmpty && tool.output.isEmpty {
                    Text("Agent tool activity").font(theme.typography.detail).foregroundStyle(theme.muted)
                }
                ForEach(tool.documents) { document in
                    let singleFile = tool.isPatch && tool.documents.count == 1
                    CodeDocumentView(document: document, directory: directory, showHeader: !singleFile,
                                     presentation: state.document(document.path), animatesChanges: live)
                }
                // A checklist says it all: what the agent was answered is under Tool details.
                if checklist != nil, !tool.failed {
                } else if let output {
                    if !together { ChatCommandBlock(output: output, failed: tool.failed) }
                } else if !tool.output.isEmpty && !tool.outputRepeatsDiff {
                    if let read = tool.sourceReadPreview {
                        ChatCodeBlock(code: tool.output, language: SyntaxHighlight.language((read.path as NSString).pathExtension),
                                      title: "Captured output", firstLine: read.firstLine, fades: true)
                    } else {
                        ChatToolOutput(output: tool.output, blocks: tool.outputBlocks)
                    }
                } else if !tool.isPatch && tool.completed && tool.output.isEmpty && item.patch == nil {
                    Text(tool.failed ? "Failed with no output" : "Done").font(theme.typography.detail).foregroundStyle(theme.muted)
                }
                let rawInput = tool.showsRawInput(requested: requested), rawOutput = tool.showsRawOutput
                if rawInput || rawOutput {
                Button { state.rawExpanded.toggle() } label: {
                    HStack {
                        Image(systemName: state.rawExpanded ? "chevron.down" : "chevron.right")
                        Text(tool.usesRawDetails ? "Raw details" : "Tool details")
                        Spacer(minLength: 0)
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 6).contentShape(Rectangle())
                        .hoverFill(RoundedRectangle(cornerRadius: 5), outset: 4)
                }.buttonStyle(.plain).font(theme.typography.detail).foregroundStyle(theme.muted)
                    .accessibilityLabel(tool.usesRawDetails ? "Raw details" : "Tool details")
                    .accessibilityValue(state.rawExpanded ? "Expanded" : "Collapsed")
                if state.rawExpanded {
                    VStack(spacing: 8) {
                        Text(ChatSearchHighlight.text(AttributedString(item.title), query: query, theme: theme))
                            .frame(maxWidth: .infinity, alignment: .leading).foregroundStyle(theme.muted)
                        if rawInput {
                            ChatCodeBlock(code: ToolPresentation.readable(item.text),
                                          language: tool.isOrchestration ? "javascript" : (ToolPresentation.json(item.text) == nil ? "text" : "json"),
                                          title: "Raw input", fades: true)
                        }
                        if rawOutput {
                            ChatCodeBlock(code: ToolPresentation.readable(item.output),
                                          language: ToolPresentation.json(item.output) == nil ? "text" : "json", title: "Raw output", fades: true)
                        }
                    }.padding(.top, 6).font(theme.typography.detail).foregroundStyle(theme.muted)
                }
                }
            }.padding(.horizontal, 12).padding(.bottom, 10).padding(.top, 2)
            }
        }
        .background {
            if expanded, layouts != nil {
            GeometryReader { geometry in
                Color.clear.onAppear { rememberHeight(geometry.size, cached: cached) }
                    .onChange(of: geometry.size) { _, size in rememberHeight(size, cached: cached) }
                    .onChange(of: formatted?.id) { _, _ in rememberHeight(geometry.size, cached: cached) }
            }
            }
        }
        .frame(minHeight: reserved, alignment: .top)
        .chatPanel(embedded ? Color.clear : nil, cornerRadius: 7, bordered: !embedded)
        .accessibilityIdentifier("tool-\(item.id)")
        .task(id: item.presentationID) {
            guard !Task.isCancelled else { return }
            let value = await ToolPresentationCache.shared.presentation(for: item)
            guard !Task.isCancelled else { return }
            formatted = (item.presentationID, value)
        }
        // An expanded row must keep its laid-out contents when it leaves the
        // viewport. Clearing them shrinks the row to its header; on return the
        // async refill pushes visible messages by the entire output height.
        // Collapsed rows have a fixed header and can release their payload.
        .onDisappear { if !expanded { formatted = nil } }
    }
    /// `folder` from "~" inside the host's home.
    private func shortened(_ folder: String) -> String {
        guard let home, home.count > 1 else { return folder }
        return folder == home ? "~" : folder.hasPrefix(home + "/") ? "~" + folder.dropFirst(home.count) : folder
    }
    private func rememberHeight(_ size: CGSize, cached: ToolPresentation?) {
        guard expanded,
              formatted?.id == item.presentationID || (formatted == nil && cached != nil) else { return }
        layouts?.remember(size, for: item.presentationID, typography: theme.typography, raw: state.rawExpanded)
    }
    private func header(_ tool: ToolPresentation?) -> some View {
            HStack(spacing: 9) {
                // One height for every symbol: a step shows the wrench until it is read, and a taller one would shrink the row then.
                Image(systemName: tool?.symbol ?? "wrench.and.screwdriver").foregroundStyle(theme.muted)
                    .frame(width: 14, height: theme.typography.detailLineHeight)
                let full = TextRendering.visible(TextRendering.prefix(
                    (requested ? tool?.title : tool?.displayTitle) ?? "Tools", scalars: 256).text)
                let detail = TextRendering.visible(TextRendering.prefix(
                    (requested ? tool?.requestedSummary(in: directory) : tool?.displaySummary(in: directory)) ?? "",
                    scalars: 180).text)
                // In the column a finished step goes by its short name. One with nothing after it, or still running (shown alone),
                // keeps all of its own; an MCP tool's says what it did only once split.
                let short = titleColumn != nil && (tool?.completed ?? item.completed) && (!detail.isEmpty || full.hasPrefix("mcp__"))
                    ? ToolStepName(of: full) : nil
                let title = short?.title ?? full
                let summary = [short?.lead, detail].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
                let titleText = Text(ChatSearchHighlight.text(AttributedString(title), query: query, theme: theme)).fontWeight(.semibold)
                if let titleColumn {
                    if short != nil {
                        // The full name on hover only where it is another: a tooltip on every step costs a toggle a third.
                        if title != full {
                            titleText.lineLimit(1).truncationMode(.tail).frame(width: titleColumn, alignment: .leading).help(full)
                        } else {
                            titleText.lineLimit(1).frame(width: titleColumn, alignment: .leading)
                        }
                    } else {
                        titleText.fixedSize().frame(minWidth: titleColumn, alignment: .leading)
                    }
                } else { titleText.fixedSize() }
                let summaryText = Text(ChatSearchHighlight.text(AttributedString(summary), query: query, theme: theme))
                    .foregroundStyle(theme.muted)
                // Opened, a summary cut by a narrow window is whole on hover: Tool details leaves out what it says.
                if expanded { summaryText.lineLimit(1).truncationMode(.middle).help(summary) }
                else { summaryText.lineLimit(1).truncationMode(.middle) }
                Spacer(minLength: 0)
                if let result = tool?.confirmedResult {
                    Text(result).foregroundStyle(theme.green).lineLimit(1)
                }
                if let tool, tool.additions > 0 { Text("+\(tool.additions)").foregroundStyle(theme.green).fixedSize() }
                if let tool, tool.deletions > 0 { Text("−\(tool.deletions)").foregroundStyle(theme.red).fixedSize() }
                if let tool, tool.failed {
                    Text(tool.exitCode.map { $0 != 0 ? "exit \($0)" : "Failed" } ?? "Failed").foregroundStyle(theme.yellow).fixedSize()
                }
                if let time = ChatTranscript.summaryElapsed(elapsed) {
                    // A fixed label per step: no monospaced-digit font variant to build for every row.
                    Text(time).foregroundStyle(theme.muted.opacity(0.75)).fixedSize()
                }
                if !requested {
                    statusIcon(failed: tool?.failed == true, completed: tool?.completed ?? item.completed)
                    Image(systemName: "chevron.right").rotationEffect(.degrees(expanded ? 90 : 0))
                        .animation(InterfaceMotion.animation(reduce: reduceMotion, duration: 0.12), value: expanded).frame(width: 8).foregroundStyle(theme.muted)
                }
            }.font(theme.typography.detail).padding(.vertical, 1)
    }

    private func statusIcon(failed: Bool, completed: Bool) -> some View {
        let symbol = failed ? "exclamationmark.circle" : completed ? "checkmark.circle" : "circle.dotted"
        return ZStack {
            Image(systemName: symbol)
                .foregroundStyle(failed ? theme.yellow : completed ? theme.green : theme.muted)
                .id(symbol).transition(statusTransition(settled: failed || completed))
        }
        .frame(width: 14)
        .animation(.easeOut(duration: settledSymbolDuration(failed || completed)), value: symbol)
        .accessibilityLabel(failed ? "Failed" : completed ? "Completed" : "Running")
        .accessibilityIdentifier("tool-status-\(item.id)")
    }

    /// A step that finishes draws its check (or its failure mark) on as its spinner fades; anything else crossfades.
    private func statusTransition(settled: Bool) -> AnyTransition {
        guard settled, !reduceMotion, #available(macOS 26, iOS 26, *) else { return .opacity }
        return .asymmetric(insertion: AnyTransition(.symbolEffect(.drawOn.byLayer)), removal: .opacity)
    }
    private func settledSymbolDuration(_ settled: Bool) -> Double { settled && !reduceMotion ? 0.3 : 0.12 }
}

/// An agent's checklist, a line per step: done ones muted, the one under way in the accent, a dropped one struck through.
struct ChatChecklistView: View {
    @Environment(\.chatTheme) private var theme
    let checklist: ChatChecklist

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            ForEach(Array(checklist.steps.enumerated()), id: \.offset) { _, step in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: step.state.symbol)
                        .foregroundStyle(step.state == .current ? theme.accent : step.state == .done ? theme.green : theme.muted)
                        .frame(width: 16)
                    Text(ChatMarkdownPolicy.inline(step.text))
                        .fontWeight(step.state == .current ? .semibold : .regular)
                        .strikethrough(step.state == .dropped)
                        .foregroundStyle(step.state == .current || step.state == .open ? theme.ink : theme.muted)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityElement(children: .combine)
                .accessibilityValue(step.state.label)
            }
        }
        .font(theme.typography.detail)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("chat-checklist")
    }
}
