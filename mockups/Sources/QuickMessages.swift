import SwiftUI

// The quick messages as the app ships them (`ChatQuickMessageRow`, `QuickMessagesSettingsView`).

private let quickMessages = ["Work on this", "Swarm it", "TL;DR"]

/// C11: the agent is done and the composer empty: the quick messages over it.
struct ChatQuickMessagesScreen: View {
    var body: some View {
        ChatShell {
            ThreadScroll {
                Bubble(text: "Review the billing webhook retries.", user: true)
                Bubble(text: "The guard keys on the attempt counter, which goes up on every retry, so a retried payment is counted twice. invoice.paid skips the guard altogether.", user: false)
            }
        } bottom: {
            VStack(spacing: 8) {
                HStack(spacing: 8) {
                    ForEach(quickMessages, id: \.self) { message in
                        Text(message).font(.subheadline.weight(.semibold)).padding(.horizontal, 14).frame(height: 36)
                            .glassEffect(.regular.interactive(), in: Capsule())
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 16)
                Composer()
            }
        } overlay: { EmptyView() }
    }
}

/// G8: Settings › Chat › Quick messages, its list always in editing.
struct QuickMessagesSettingsScreen: View {
    var body: some View {
        SettingsSheet(title: "Quick messages") {
            Section {
                Toggle("Show above the message field", isOn: .constant(true))
            } footer: { Text("They appear when the agent has finished and the field is empty.") }
            Section {
                ForEach(quickMessages, id: \.self) { Text($0) }.onMove { _, _ in }.onDelete { _ in }
                Button("Add message", systemImage: "plus") {}
            } header: { Text("Messages") } footer: { Text("A tap sends the message. Hold it to edit it first.") }
        }
        .environment(\.editMode, .constant(.active))
    }
}
