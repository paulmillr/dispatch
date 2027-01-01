import DispatchCore
import SwiftUI

/// Settings › Features › Chat mode › Quick messages, the list: a row per message, edited in place and dragged by its grip.
/// A message is saved as its field is left, like the startup command; a blank one goes.
struct QuickMessagesSetting: View {
    @Binding var messages: [String]
    @Environment(\.appTypography) private var typography
    @State private var rows: [Row] = []
    @FocusState private var editing: UUID?

    struct Row: Identifiable, Equatable {
        let id = System.uuid()
        var text: String
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach($rows) { $row in
                HStack(spacing: 8) {
                    Image(systemName: "line.3.horizontal").foregroundStyle(SettingsControlStyle.detail)
                        .frame(width: 18, height: 22).contentShape(Rectangle())
                        .overlay { reorder(row) }
                        .accessibilityHidden(true)
                    TextField("Message", text: $row.text)
                        .textFieldStyle(.roundedBorder).font(typography, .label)
                        .focused($editing, equals: row.id)
                        .onSubmit(commit)
                        .accessibilityIdentifier("settings-quick-message")
                        .accessibilityAction(named: "Move Up") { move(row.id, by: -1) }
                        .accessibilityAction(named: "Move Down") { move(row.id, by: 1) }
                    Button { remove(row.id) } label: {
                        Image(systemName: "xmark").foregroundStyle(SettingsControlStyle.detail)
                            .frame(width: 22, height: 22).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Remove").accessibilityLabel("Remove “\(row.text)”")
                }
            }
            HStack(spacing: 8) {
                Button("Add Message") { add() }
                    .disabled(rows.count >= ChatQuickMessages.limit)
                    .accessibilityIdentifier("settings-quick-messages-add")
                if messages != ChatQuickMessages.standard.texts {
                    Button("Restore Defaults") { editing = nil; messages = ChatQuickMessages.standard.texts; load() }
                        .accessibilityIdentifier("settings-quick-messages-restore")
                }
            }
        }
        .padding(.bottom, 9)
        .onAppear(perform: load)
        .onDisappear(perform: commit)
        .onChange(of: editing) { _, now in if now == nil || rows.contains(where: { $0.id != now && Self.blank($0) }) { commit() } }
        // Changed from outside (an import, a reset): typing only ever sets what it saved.
        .onChange(of: messages) { _, messages in if messages != ChatQuickMessages(rows.map(\.text)).texts { load() } }
    }

    private static func blank(_ row: Row) -> Bool { row.text.allSatisfy(\.isWhitespace) }

    private func load() { rows = messages.map { Row(text: $0) } }

    /// Saves the list; blank rows go, but for the one being typed in.
    private func commit() {
        rows.removeAll { Self.blank($0) && $0.id != editing }
        let next = ChatQuickMessages(rows.map(\.text)).texts
        if next != messages { messages = next }
    }

    private func add() {
        commit()
        let row = Row(text: "")
        rows.append(row)
        editing = row.id
    }

    private func remove(_ id: UUID) {
        rows.removeAll { $0.id == id }
        commit()
    }

    private func move(_ id: UUID, by offset: Int) {
        guard let from = rows.firstIndex(where: { $0.id == id }), rows.indices.contains(from + offset) else { return }
        rows.swapAt(from, from + offset)
        commit()
    }

    /// Local, pasteboard-free reordering, as the queue's.
    private func reorder(_ target: Row) -> some View {
        LocalReorder(item: .quickMessage(target.id), edge: .vertical, dragLabel: String(target.text.prefix(40)), accepts: { item in
            guard case .quickMessage(let id) = item else { return false }
            return id != target.id
        }) { item, after in
            guard case .quickMessage(let id) = item, let from = rows.firstIndex(where: { $0.id == id }) else { return }
            let row = rows.remove(at: from)
            guard let to = rows.firstIndex(where: { $0.id == target.id }) else { return rows.insert(row, at: from) }
            rows.insert(row, at: to + (after ? 1 : 0))
            commit()
        }
    }
}
