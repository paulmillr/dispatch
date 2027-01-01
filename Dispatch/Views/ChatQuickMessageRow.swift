import DispatchCore
import SwiftUI

/// Ready-made messages over the composer once the agent is done (`ChatCoordinator.offersQuickMessages`): a click sends one
/// as if it had been typed, a right click offers to edit it first.
struct ChatQuickMessageRow: View {
    private var theme: ChatTheme { ChatThemeStore.shared.current }
    let session: ChatSession
    let coordinator: ChatCoordinator

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 6) {
                ForEach(coordinator.quickMessages, id: \.self) { chip($0) }
            }
        }
        .scrollIndicators(.never)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .scrollClipDisabled()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Quick messages")
        .accessibilityIdentifier("chat-quick-messages")
    }

    private func chip(_ message: String) -> some View {
        Button { coordinator.sendQuickMessage(message, to: session) } label: {
            Text(message).font(theme.typography.detail).foregroundStyle(theme.ink).lineLimit(1)
                .frame(maxWidth: 260).fixedSize()
                .padding(.horizontal, 10)
                .frame(height: max(24, theme.typography.detailLineHeight + 8))
                .hoverFill(Capsule())
                .modifier(ChipSurface())
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .help("Send “\(message)” · right-click to edit it first")
        .accessibilityLabel(message).accessibilityHint("Sends the message")
        .contextMenu {
            Button("Send") { coordinator.sendQuickMessage(message, to: session) }
            Button("Edit First") { coordinator.editQuickMessage(message, in: session) }
        }
    }

    /// Glass of its own, as every bare row over the composer has, else the flat chrome's outlined panel.
    private struct ChipSurface: ViewModifier {
        func body(content: Content) -> some View {
            if LiquidGlassStore.shared.active { content.liquidGlass(in: Capsule(), interactive: true) }
            else { content.chatPanel(.clear, cornerRadius: 20) }
        }
    }
}
