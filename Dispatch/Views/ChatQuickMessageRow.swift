import DispatchCore
import SwiftUI

/// Ready-made messages in the composer's footer, between the model and the buttons, once the agent is done
/// (`ChatCoordinator.offersQuickMessages`): a click sends one as if it had been typed, a right click offers to edit it
/// first. It takes the room the footer has to spare and asks for none: what does not fit is in a menu at the end, all of
/// them in a narrow pane.
struct ChatQuickMessageRow: View {
    private var theme: ChatTheme { ChatThemeStore.shared.current }
    let session: ChatSession
    let coordinator: ChatCoordinator

    /// No taller than the footer's buttons (`ChatReplyButton`), so that the row never grows for it.
    private var height: CGFloat { max(20, theme.typography.detailLineHeight + 6) }

    var body: some View {
        let messages = coordinator.quickMessages
        ViewThatFits(in: .horizontal) {
            ForEach(Array((0...messages.count).reversed()), id: \.self) { shown in
                HStack(spacing: 6) {
                    ForEach(messages.prefix(shown), id: \.self) { chip($0) }
                    if shown < messages.count { menu(Array(messages.dropFirst(shown)), alone: shown == 0) }
                }
                .fixedSize()
            }
        }
        // Its own ideal would fold the whole footer sooner (`ChatView.composerFooter`): the menu's alone.
        .frame(minWidth: 0, idealWidth: height, maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Quick messages")
        .accessibilityIdentifier("chat-quick-messages")
    }

    private func chip(_ message: String) -> some View {
        Button { coordinator.sendQuickMessage(message, to: session) } label: {
            Text(message).font(theme.typography.detail).foregroundStyle(theme.ink.opacity(0.85)).lineLimit(1)
                .frame(maxWidth: 200).fixedSize()
                .padding(.horizontal, 9)
                .modifier(ChipSurface(height: height))
        }
        .buttonStyle(.plain)
        .help("Send “\(message)”" + (key(message).map { " · \($0)" } ?? "") + " · right-click to edit it first")
        .accessibilityLabel(message).accessibilityHint("Sends the message")
        .contextMenu {
            Button("Send") { coordinator.sendQuickMessage(message, to: session) }
            Button("Edit First") { coordinator.editQuickMessage(message, in: session) }
        }
    }

    /// Its key (Settings › Keyboard), for the first nine.
    private func key(_ message: String) -> String? {
        coordinator.quickMessages.prefix(9).firstIndex(of: message).flatMap { KeyGroupsStore.shared.current.shortcut(\.messages, String($0 + 1)) }
    }

    /// The messages without a chip. `alone`, its glyph says what it is rather than that there is more.
    private func menu(_ messages: [String], alone: Bool) -> some View {
        Menu {
            ForEach(messages, id: \.self) { message in Button(message) { coordinator.sendQuickMessage(message, to: session) } }
            Divider()
            Menu("Edit First") {
                ForEach(messages, id: \.self) { message in Button(message) { coordinator.editQuickMessage(message, in: session) } }
            }
        } label: {
            // One text: a menu's label otherwise takes the ink.
            Text(Image(systemName: alone ? "bolt" : "ellipsis")).font(theme.typography.detail).foregroundStyle(theme.ink.opacity(0.85))
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .frame(minWidth: height)
        .modifier(ChipSurface(height: height))
        .help(alone ? "Quick messages" : "More quick messages")
        .accessibilityLabel(alone ? "Quick messages" : "More quick messages")
        .accessibilityIdentifier("chat-quick-messages-more")
    }

    /// The composer is the glass (or the panel): a faint fill on it, no glass of their own.
    private struct ChipSurface: ViewModifier {
        private var theme: ChatTheme { ChatThemeStore.shared.current }
        let height: CGFloat
        func body(content: Content) -> some View {
            let shape = ChatQuickMessageRow.glassChipShape(corner: 6)
            content.frame(height: height).hoverFill(shape).background(theme.ink.opacity(0.07), in: shape).contentShape(shape)
        }
    }
}
