import SwiftUI
import UIKit

/// C3: a side conversation, pushed over the main thread: "‹ Main" returns (the side stays open, a capsule over the main
/// composer comes back to it), the header says what it may do ("read-only", "can make changes") and whose side it is,
/// then its own thread and composer ("Ask on the side"). The ⋯ menu brings the last answer into
/// the main composer, turns a /btw into a /side ("Allow changes", asking its question again with full permissions,
/// where the agent offers /side), copies it, and ends it (its process too).
struct ChatSideScreen: View {
    let session: MobileChatSession
    @Bindable var side: MobileSideConversation
    /// The main conversation's title ("Billing webhook retries").
    var conversation: String
    @Environment(\.dismiss) private var dismiss
    @Environment(\.tabsColumnWidth) private var columnWidth
    @FocusState private var focused: Bool
    @State private var column: CGFloat = 370
    @ScaledMetric(relativeTo: .callout) private var measure = ChatMeasure.standard
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var reveal = ChatReveal()
    @ScaledMetric(relativeTo: .caption2) private var revealWidth = ChatRevealDetail.width
    @ReduceMotion private var reduceMotion

    /// A side answer's corner (`ChatCorner.reply`), told against now: the side's turns are minutes old at most.
    private func corner(_ row: ChatThreadRow, summary: ChatTurnSummary?) -> ChatCorner? {
        ChatCorner.reply(time: row.time, summary: summary, now: Date(),
                         metrics: ChatCornerMetrics(column: column, measure: measure, size: typeSize))
    }

    @State private var openedThoughts: Set<String> = []
    /// The thought read whole.
    @State private var thought: ChatStep?

    var body: some View {
        ScrollView {
            VStack(spacing: 8) {
                ForEach(side.rows) { row in
                    switch row.kind {
                    case .user:
                        ChatRevealSent(reveal: reveal, corner: corner(row, summary: nil)) {
                            ChatUserMessage(text: row.item.text)
                        }
                    case .agent(let summary):
                        let (corner, time) = ChatCorner.swiped(time: row.time, summary: summary, now: Date(),
                                                               metrics: ChatCornerMetrics(column: column, measure: measure, size: typeSize))
                        ChatRevealReceived(reveal: reveal, time: time) {
                            ChatBubble(side: .agent) {
                                MobileChatMarkdownView(text: row.item.text, corner: corner)
                            }
                            .environment(\.openURL, MobileChatMarkdown.openURL)
                            .contextMenu { Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = row.item.text } }
                        }
                    case .thoughts(let thoughts):
                        ChatThoughtBubble(thoughts: thoughts, live: thoughts.current && side.busy, open: openedThoughts.contains(row.id),
                                          toggle: { openedThoughts.formSymmetricDifference([row.id]) }, read: { thought = ChatStep($0, directory: nil) })
                    case .notice:
                        if row.item.isError {
                            ChatErrorNotice(whole: row.item.output.nilIfEmpty) { Text(row.item.text) }
                        } else {
                            Text(row.item.text).font(.caption).foregroundStyle(.secondary).frame(maxWidth: .infinity)
                        }
                    }
                }
                ForEach(side.pending) { item in
                    ChatUserMessage(text: item.text, faded: true)
                }
                if let permission = side.permission {
                    permissionCard(permission.display)
                }
                if side.busy {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("\(session.agentName) is answering on the side…").font(.footnote).foregroundStyle(.secondary)
                        Spacer(minLength: 0)
                    }
                    .padding(.leading, 6)
                }
                if let failure = side.failure {
                    ChatNote(text: failure).onTapGesture { side.failure = nil }
                }
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 12)
            .background(ChatKeyboardDragDismissal())
        }
        .defaultScrollAnchor(.bottom)
        .sheet(item: $thought) { ChatStepOutputSheet(session: session, step: $0) }
        .scrollDismissesKeyboard(.interactively)
        .gesture(ChatRevealPan(reveal: reveal, width: revealWidth + ChatRevealDetail.gap, reduceMotion: reduceMotion))
        // Soft at both edges, as the thread's (`ChatThreadView`): left to the system, an iPhone drew the top as the hard one.
        .scrollEdgeEffectStyle(.soft, for: .all)
        .onGeometryChange(for: CGFloat.self, of: { $0.size.width - 32 }) { column = $0 }
        .environment(\.chatColumnWidth, column)
        .environment(\.chatMeasure, measure)
        .safeAreaBar(edge: .bottom) {
            CodeComposer(text: $side.draft, placeholder: "Ask on the side", working: false,
                         focus: $focused, send: { side.send() }, steer: nil, stop: {},
                         dictationOwner: ObjectIdentifier(side))
                .disabled(side.ended)
        }
        .background(Color.canvas)
        .tabsPushedScreen()
        .toolbar(.visible, for: .navigationBar)
        .toolbar {
            TabsScreenHeader(title: "Side conversation", column: columnWidth, trailingWidth: 44) {
                TabsBackPill(label: "Main") { dismiss() }
            } subtitle: {
                Text([side.readOnly ? "read-only" : "can make changes", conversation].filter { !$0.isEmpty }.joined(separator: " · "))
                    .accessibilityIdentifier("chat-side-scope")
            } trailing: {
                menu
            }
        }
        .onAppear { if side.question == nil { focused = true } }
    }

    private var menu: some View {
        Menu {
            Button("Bring into Main Thread", systemImage: "arrow.turn.down.left") {
                if let answer = side.lastAnswer { session.bringIntoMain(answer) }
                dismiss()
            }
            .disabled(side.lastAnswer == nil)
            if side.readOnly, session.offersSide(.side) {
                Button("Allow Changes (/side)", systemImage: "pencil") { session.allowChanges() }
                    .disabled(side.question == nil || side.ended)
            }
            Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = side.lastAnswer }
                .disabled(side.lastAnswer == nil)
            Divider()
            Button(role: .destructive) { session.endSide() } label: {
                DestructiveMenuLabel(title: "End side conversation", symbol: "xmark")
            }
        } label: {
            Image(systemName: "ellipsis")
                .font(.body.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .tint(Color.primary)
        .glassEffect(.regular.interactive(), in: Circle())
        .accessibilityLabel("Side conversation menu")
    }

    private func permissionCard(_ permission: ChatSidePermission) -> some View {
        VStack(spacing: 6) {
            ChatBubble(side: .agent) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(permission.title)
                    Text(permission.operation)
                        .font(.footnote.monospaced())
                        .padding(.horizontal, 10)
                        .padding(.vertical, 8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color.approvalCode, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                }
            }
            HStack(spacing: 8) {
                Spacer()
                ChatChip(title: "Deny", hint: "Refuses the side conversation’s request") { side.answer(allow: false, shown: permission.id) }
                if !side.readOnly {
                    ChatChip(title: "Allow", prominent: true, hint: "Allows the side conversation’s request") { side.answer(allow: true, shown: permission.id) }
                }
            }
        }
    }
}
