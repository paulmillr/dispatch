import DispatchCore
import SwiftUI

/// Ready-made messages over the composer once the agent is done (`MobileChatSession.offersQuickMessages`), in one row that
/// scrolls sideways: a tap sends one as if it had been typed, a hold offers to edit it first.
struct ChatQuickMessageRow: View {
    let messages: [String]
    let send: (String) -> Void
    let edit: (String) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 8) {
                ForEach(messages, id: \.self) { chip($0) }
            }
            .padding(.horizontal, 16)
        }
        .scrollIndicators(.hidden)
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        // The glass and its shadow reach past the row.
        .scrollClipDisabled()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Quick messages")
        .accessibilityIdentifier("chat-quick-messages")
    }

    private func chip(_ message: String) -> some View {
        Menu {
            Button("Send", systemImage: "arrow.up") { send(message) }
            Button("Edit First", systemImage: "pencil") { edit(message) }
        } label: {
            Text(message)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Color.primary)
                .lineLimit(1)
                .frame(maxWidth: typeSize.isAccessibilitySize ? 320 : 240)
                .fixedSize()
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .frame(minHeight: 36)
                .chatSurface(Capsule())
                // A 44 point target around the 36 point chip.
                .padding(.vertical, 4)
                .contentShape(Rectangle())
        } primaryAction: {
            send(message)
        }
        .buttonStyle(.plain)
        .menuOrder(.fixed)
        .menuHoldHaptic()
        .accessibilityLabel(message)
        .accessibilityHint("Sends the message")
        .accessibilityAction(named: "Edit First") { edit(message) }
    }
}
