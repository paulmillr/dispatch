import SwiftUI

// The tab header as the app ships it (2026-11-10, `TabScreenHeader`, `TabsTitleCapsuleView`), as Messages heads a
// conversation: Back alone in its glass circle with the needs-you count; beside it one glass capsule holding the host's
// glyph on a disc of its colour, the tab's title and host · folder under it, one line each; the mode button alone on
// the right (B7's). A tap on the capsule opens the tab's one menu (`TabMenuItems`), headed by the tab's name and host: on
// Chat Model (the model and effort under it), Side conversation, Search, the host's Stats; the pane picker when there are
// several; Rename…, Move to, Close Tab (Detach is the rows'). A space's screen heads itself the same way, with its branch.

/// The capsule: the host's disc, the title over host · folder.
struct TitleCapsuleMock: View {
    let title: String
    var subtitle: AnyView = AnyView(TabSubtitle())
    var branch: String? = nil
    private var name: Text {
        guard let branch else { return Text(title) }
        return Text("\(Text(title))  \(Text(branch).font(.caption.weight(.semibold)).foregroundStyle(.secondary))")
    }
    var body: some View {
        HStack(spacing: 8) {
            HostGlyphMock(size: 18)
                .frame(width: 36, height: 36)
                .background(hostTint.opacity(0.18), in: Circle())
            VStack(alignment: .leading, spacing: 0) {
                name.font(.subheadline.weight(.semibold)).lineLimit(1)
                subtitle.font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(.leading, 4)
        .padding(.trailing, 16)
        .frame(minHeight: 44)
        .glassEffect(.regular.interactive(), in: Capsule())
    }
}

/// Back's circle, the title capsule, the mode button.
struct CapsuleTabHeader: ToolbarContent {
    let title: String
    var subtitle: AnyView = AnyView(TabSubtitle())
    let state: ModeButtonState
    /// In the mode button's place (conversation mode's waveform).
    var trailing: AnyView? = nil
    /// Back's needs-you count.
    var count: Int? = 2
    var branch: String? = nil
    /// The bar's room for Back and the capsule: the phone's width less its margins and the mode button.
    var room: CGFloat = 402 - 52 - 52
    var body: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            HStack(spacing: 12) {
                BackPill(count: count).fixedSize()
                TitleCapsuleMock(title: title, subtitle: subtitle, branch: branch).layoutPriority(1)
                Spacer(minLength: 0)
            }
            .frame(width: room, alignment: .leading)
        }
        .sharedBackgroundVisibility(.hidden)
        ToolbarItem(placement: .topBarTrailing) {
            if let trailing { trailing } else { ModeToggle(state: state) }
        }
        .sharedBackgroundVisibility(trailing == nil ? .automatic : .hidden)
    }
}

/// Chat shown.
struct CapsuleChatScreen: View {
    var title = "Billing webhook retries"
    var body: some View {
        NavigationStack {
            Transcript()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.canvas)
                .scrollEdgeEffectStyle(.soft, for: .bottom)
                .safeAreaBar(edge: .bottom) { Composer() }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    CapsuleTabHeader(title: title, subtitle: AnyView(TabSubtitle(folder: "app")),
                                     state: ModeButtonState(shown: .chat, agent: true))
                }
        }
    }
}

/// B8c: the capsule tapped on Chat: the tab's menu under it.
struct CapsuleMenuScreen: View {
    var body: some View {
        ZStack(alignment: .topLeading) {
            CapsuleChatScreen()
            // Over the capsule, as the system opens a menu from its button.
            MenuMock(header: "Billing webhook retries · mba2", groups: [
                [.init(title: "Model", symbol: "cpu", note: "fable 5.1 · high")],
                [.init(title: "Side conversation", symbol: "bubble.left.and.text.bubble.right"), .init(title: "Search", symbol: "magnifyingglass"),
                 .init(title: "Stats", symbol: "gauge.with.dots.needle.33percent")],
                [.init(title: "Rename…", symbol: "pencil"), .init(title: "Move to", symbol: "rectangle.portrait.and.arrow.right", chevron: true),
                 .init(title: "Close Tab", symbol: "xmark")],
            ])
            .padding(.leading, 70)
        }
    }
}

/// B8d: a long title (a Claude tab named after its prompt): one line, cut, host · folder still under it.
struct CapsuleLongTitleScreen: View {
    var body: some View {
        CapsuleChatScreen(title: "See how we can speed up the build without writing new code yet")
    }
}
