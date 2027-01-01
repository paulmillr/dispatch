import DispatchCore
import SwiftUI

/// Settings › Chat › Quick messages: whether they show over the composer, and the list: a row is edited in place, dragged
/// by its grip and deleted as in any list being edited. Saved as it changes.
struct QuickMessagesSettingsView: View {
    @AppStorage(MobileSettings.quickMessagesShownKey) private var shown = true
    @AppStorage(MobileSettings.quickMessagesKey) private var saved = ChatQuickMessages.standard
    @State private var rows: [Row] = []
    @FocusState private var editing: UUID?

    struct Row: Identifiable, Equatable {
        let id = UUID()
        var text: String
    }

    var body: some View {
        SettingsScreen(title: "Quick messages") {
            Section {
                Toggle("Show above the message field", isOn: $shown)
                    .accessibilityIdentifier("settings-quick-messages-shown")
            } footer: {
                Text("They appear when the agent has finished and the field is empty.")
            }
            Section {
                ForEach($rows) { $row in
                    TextField("Message", text: $row.text)
                        .focused($editing, equals: row.id)
                        .submitLabel(.done)
                        .accessibilityIdentifier("settings-quick-message")
                }
                .onMove { rows.move(fromOffsets: $0, toOffset: $1) }
                .onDelete { rows.remove(atOffsets: $0) }
                Button("Add message", systemImage: "plus", action: add)
                    .disabled(rows.count >= ChatQuickMessages.limit)
                    .accessibilityIdentifier("settings-quick-messages-add")
            } header: {
                Text("Messages")
            } footer: {
                Text("A tap sends the message. Hold it to edit it first.")
            }
            if saved != .standard {
                Section {
                    Button("Restore defaults") { editing = nil; rows = ChatQuickMessages.standard.texts.map { Row(text: $0) } }
                        .accessibilityIdentifier("settings-quick-messages-restore")
                }
            }
        }
        // Grips and delete buttons at once: this screen is for editing the list.
        .environment(\.editMode, .constant(.active))
        .onAppear { if rows.isEmpty { rows = saved.texts.map { Row(text: $0) } } }
        .onChange(of: rows) { _, rows in saved = ChatQuickMessages(rows.map(\.text)) }
        // A row left blank goes once it is left.
        .onChange(of: editing) { old, _ in
            rows.removeAll { $0.id == old && $0.text.allSatisfy(\.isWhitespace) }
        }
    }

    private func add() {
        let row = Row(text: "")
        rows.append(row)
        editing = row.id
    }
}
