import SwiftUI

// Spaces and Agents, two ways to switch between them (P4, P5). Both have the pencil and "+" at the bar's trailing end and
// no filter chips over the tree (its Agents chip named the same thing as the Agents section).

/// How the phone's root switches sections; nil draws the earlier root (P1, A1).
enum RootStyle {
    /// P4: the system tab bar, Spaces and Agents alone (New is the bar's "+"); Agents keeps its chips.
    case tabs
    /// P5: the app's name as the large title, chips pinned under it, and no tab bar; Agents' filters go into its Group menu.
    case chips
}

/// P4's tab bar: two tabs, Agents badged with the needs-you count.
struct SectionTabBar<Content: View>: View {
    let selected: Int
    @ViewBuilder var content: Content
    var body: some View {
        TabView(selection: .constant(selected)) {
            Tab(value: 0) { if selected == 0 { content } else { Color.canvas } } label: {
                Label { Text("Spaces") } icon: { Image(systemName: "square.on.square").environment(\.symbolVariants, .none) }
            }
            Tab(value: 1) { if selected == 1 { content } else { Color.canvas } } label: {
                Label { Text("Agents") } icon: { Image(systemName: "bubble.left.and.bubble.right").environment(\.symbolVariants, .none) }
            }
            .badge(2)
        }
        .tint(.primary)
    }
}

/// P5's chips: the app's filter chips (`AgentsChips`) as the root's sections, the shown one filled pink, Agents with the
/// needs-you count.
struct SectionChips: View {
    let selected: Int
    var body: some View {
        HStack(spacing: 8) {
            chip("Spaces", "square.on.square", 0)
            chip("Agents", "text.bubble", 1, count: 2)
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
    }
}

/// The root's title: the section's name over a tab bar (P4), the app's with the chips under it (P5).
struct SectionTitle: ViewModifier {
    let style: RootStyle
    let selected: Int
    func body(content: Content) -> some View {
        switch style {
        case .tabs:
            content.navigationTitle(selected == 0 ? "Spaces" : "Agents").toolbarTitleDisplayMode(.large)
        case .chips:
            content.navigationTitle("Dispatch").toolbarTitleDisplayMode(.large)
                .safeAreaBar(edge: .top) {
                    SectionChips(selected: selected)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 16).padding(.top, 4).padding(.bottom, 8)
                }
        }
    }
}

/// The bar of both: the section's own control and "+" trailing.
struct SectionToolbar: ToolbarContent {
    let selected: Int
    var body: some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            Button {} label: { Image(systemName: selected == 0 ? "pencil" : "rectangle.3.group").foregroundStyle(Color.primary) }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button {} label: { Image(systemName: "plus").foregroundStyle(Color.primary) }
        }
    }
}
