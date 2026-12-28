import SwiftUI

// The phone's root (`MobileRoot`): the app's name as the large title, Spaces and Agents as chips pinned under it
// (`MobileSectionChips`), no tab bar. The bar holds the section's own control on the left and "+" on the right.

/// The sections' chips, the shown one filled in the accent, Agents with the needs-you count.
struct SectionChips: View {
    let selected: Int
    var needsYou = 2
    var body: some View {
        HStack(spacing: 8) {
            chip("Spaces", "square.on.square", 0)
            chip("Agents", "text.bubble", 1, count: needsYou)
        }
        .fixedSize()
    }

    private func chip(_ title: String, _ symbol: String, _ index: Int, count: Int = 0) -> some View {
        let on = index == selected
        return HStack(spacing: 5) {
            Image(systemName: symbol).font(.caption.weight(.semibold))
            Text(title).font(.subheadline.weight(.semibold))
            if count > 0 {
                Text("\(count)").font(.caption2.weight(.bold)).monospacedDigit().foregroundStyle(.white)
                    .padding(.horizontal, 5).frame(minWidth: 16, minHeight: 16)
                    .background(Color.stateUnread, in: Capsule())
            }
        }
        .lineLimit(1)
        .foregroundStyle(on ? Color.onAccent : .primary)
        .padding(.horizontal, 12).frame(minHeight: 34)
        .background { if on { Capsule().fill(Color.dispatchPink) } }
        .glassEffect(.regular.interactive(), in: Capsule())
        .padding(.vertical, 5)
    }
}

/// A section over the phone's root: the title, the chips, the bar. `selected` 0 Spaces, 1 Agents.
struct RootScreen<Content: View>: View {
    let selected: Int
    var needsYou = 2
    /// Agents without a row to group has no Group menu.
    var control = true
    @ViewBuilder var content: Content
    @Environment(\.agentsMenuLit) private var lit
    var body: some View {
        NavigationStack {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.canvas)
                .navigationTitle("Dispatch").toolbarTitleDisplayMode(.large)
                .safeAreaBar(edge: .top, spacing: 0) {
                    SectionChips(selected: selected, needsYou: needsYou)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 16).padding(.top, -4).padding(.bottom, 3)
                }
                .toolbar {
                    if control {
                        ToolbarItem(placement: .topBarLeading) {
                            Button {} label: { Image(systemName: selected == 0 ? "pencil" : "rectangle.3.group").foregroundStyle(lit ? Color.dispatchPink : Color.primary) }
                        }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button {} label: { Image(systemName: "plus").foregroundStyle(Color.primary) }
                    }
                }
        }
    }
}

/// A menu as iOS draws one from a button or a held row: glyphs before the titles, checks before those.
struct MenuMock: View {
    struct Item: Identifiable {
        var title: String
        var symbol: String
        var note: String? = nil
        var checked: Bool? = nil
        var destructive = false
        var chevron = false
        var dimmed = false
        var id: String { title }
    }
    var header: String? = nil
    /// Groups, a divider between two.
    let groups: [[Item]]
    var width: CGFloat = 250

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let header {
                Text(header).font(.footnote).foregroundStyle(.secondary).lineLimit(1).padding(.horizontal, 28).padding(.top, 10).padding(.bottom, 4)
            }
            ForEach(Array(groups.enumerated()), id: \.offset) { index, items in
                if index > 0 { Rectangle().fill(Color.primary.opacity(0.12)).frame(height: 0.5).padding(.horizontal, 24).padding(.vertical, 10) }
                ForEach(items) { row($0) }
            }
        }
        .padding(.vertical, 10)
        .frame(width: width, alignment: .leading)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 32, style: .continuous))
    }

    private func row(_ item: Item) -> some View {
        HStack(spacing: 12) {
            if let checked = item.checked {
                Image(systemName: "checkmark").font(.subheadline.weight(.semibold)).opacity(checked ? 1 : 0).frame(width: 14).padding(.trailing, -4)
            }
            Image(symbol: item.symbol).font(.body).frame(width: 24)
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title).font(.body).lineLimit(1)
                if let note = item.note { Text(note).font(.footnote).foregroundStyle(.secondary) }
            }
            Spacer(minLength: 0)
            if item.chevron { Image(systemName: "chevron.right").font(.footnote.weight(.semibold)) }
        }
        .foregroundStyle(item.destructive ? Color(uiColor: .systemRed) : .primary)
        .opacity(item.dimmed ? 0.35 : 1)
        .padding(.leading, item.checked == nil ? 26 : 18).padding(.trailing, 20)
        .frame(minHeight: 42)
        .padding(.vertical, item.note == nil ? 0 : 8)
    }
}
