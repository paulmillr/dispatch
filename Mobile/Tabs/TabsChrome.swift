import SwiftUI
import UIKit

/// The host's glyph on a disc of its tint (15 %), as every row and header draws it (M2a, M2c, M4d).
struct TabsHostDisc: View {
    let host: TabsHost
    var size: CGFloat = 44
    var glyph: CGFloat? = nil

    var body: some View {
        HostGlyph(host: host.glyphRecord, size: glyph ?? size * 0.5)
            .foregroundStyle(host.tint)
            .frame(width: size, height: size)
            .background(host.tint.opacity(0.15), in: Circle())
            .accessibilityHidden(true)
    }
}

/// The mockup's own line glyphs where no SF Symbol draws them: drawn on its 24 point grid with a 1.8 point stroke,
/// scaled to the frame they are given.
struct TabsMockupGlyph: View {
    let path: (inout Path) -> Void

    /// A square speech bubble with its tail lower left (M2a's chat rows).
    static var chat: TabsMockupGlyph {
        TabsMockupGlyph { path in
            path.move(to: CGPoint(x: 3.5, y: 5))
            path.addLine(to: CGPoint(x: 20.5, y: 5))
            path.addLine(to: CGPoint(x: 20.5, y: 16))
            path.addLine(to: CGPoint(x: 11.5, y: 16))
            path.addLine(to: CGPoint(x: 7, y: 20))
            path.addLine(to: CGPoint(x: 7, y: 16))
            path.addLine(to: CGPoint(x: 3.5, y: 16))
            path.closeSubpath()
        }
    }

    var body: some View {
        Canvas { context, size in
            var shape = Path()
            path(&shape)
            let scale = min(size.width, size.height) / 24
            let transform = CGAffineTransform(translationX: (size.width - 24 * scale) / 2, y: (size.height - 24 * scale) / 2)
                .scaledBy(x: scale, y: scale)
            context.stroke(shape.applying(transform), with: .foreground,
                           style: StrokeStyle(lineWidth: 1.8 * scale, lineCap: .round, lineJoin: .round))
        }
        .accessibilityHidden(true)
    }
}

/// The glass pills of the pushed screens' headers (M2c, M4a, M4d): 44 points high, the app tint for text.
struct TabsHeaderPill<Label: View>: View {
    /// The mockup's: 16 after a word.
    var trailing: CGFloat = 16
    let action: () -> Void
    @ViewBuilder var label: Label

    var body: some View {
        Button(action: action) {
            label
                .font(.body)
                .foregroundStyle(Color.dispatchPink)
                .fixedSize()
                .padding(.leading, 12)
                .padding(.trailing, trailing)
                .frame(height: 44)
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: Capsule())
        // The pointer's highlight in the pill's shape: a plain button gets none, and interactive glass none either.
        .contentShape(.hoverEffect, Capsule())
        .hoverEffect(.highlight)
        .fixedSize()
        // The navigation bar keeps its height: the pill's text grows to xxxLarge, larger sizes show the large content
        // viewer on a long press, as the system's bar buttons do.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityShowsLargeContentViewer()
    }
}

/// The back pill: a chevron and the previous screen's title (a tab's is `TabsBackDisc`).
struct TabsBackPill: View {
    /// A screen's name truncates past this, so the bar keeps room for the title and the trailing pill: a long space
    /// or tab name pushed every item into the bar's "…" menu.
    static let labelWidth: CGFloat = 120

    let label: String
    let action: () -> Void

    var body: some View {
        TabsHeaderPill(action: action) {
            HStack(spacing: 4) {
                TabsBackChevron()
                TabsCappedWidth(max: Self.labelWidth) {
                    Text(label)
                        .font(.body)
                        .lineLimit(1)
                }
            }
        }
        .accessibilityLabel("Back to \(label)")
    }
}

/// Back on a tab that is gone (no tab, no title capsule beside it): the system's chevron
/// circle without a label; how many conversations elsewhere need the user is a badge on its corner (Messages' unread
/// count). VoiceOver still names the screen it returns to, and reads the count as its value.
struct TabsBackDisc: View {
    /// The screen Back returns to.
    let back: String
    var needsYou = 0
    let action: () -> Void

    var body: some View {
        TabsGlassDiscButton(symbol: "chevron.left", label: "Back to \(back)", font: .system(size: 20, weight: .semibold), tint: .dispatchPink, action: action)
        .overlay(alignment: .topTrailing) {
            if needsYou > 0 {
                TabsCountBadge(label: "\(needsYou)")
                    .offset(x: 6, y: -4)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityValue(Self.value(needsYou))
    }

    /// "2 conversations need you"; nothing for none.
    static func value(_ needsYou: Int) -> String {
        needsYou > 0 ? "\(needsYou) \(needsYou == 1 ? "conversation needs" : "conversations need") you" : ""
    }
}

/// The back pill's chevron at the glyph's 11 points, as the mockup's: the symbol's image carries side bearings that
/// made every back pill 6 points wider than M2c's and M4a's. Its own view, so its width scales under the pill's
/// Dynamic Type cap.
private struct TabsBackChevron: View {
    @ScaledMetric(relativeTo: .body) private var width: CGFloat = 11
    var body: some View {
        Image(systemName: "chevron.left")
            .scaledFont(19, weight: .medium, relativeTo: .body)
            .frame(width: width)
    }
}

/// The header of a pushed screen (M2c, M4a, M6a) as navigation bar items: back pill, title with its subtitle, a
/// trailing control. In the bar, not over the content: a hidden bar on a pushed screen hides it for the whole stack
/// at the start of the push, and the screen underneath jumped up for a frame (a screen recording showed it).
struct TabsScreenHeader<Back: View, Subtitle: View, Trailing: View>: ToolbarContent {
    /// The leading item's widest: the column (`tabsColumnWidth`; the window before it is measured) less the bar's
    /// margins (20 each side), the trailing control (a tab's 44 point host disc, or the split's Terminal / Chat switch)
    /// and the 12 the bar leaves before it.
    @MainActor static func leadingWidth(column: CGFloat?, trailing: CGFloat = 44, atTrailingEdge: Bool = true) -> CGFloat {
        let measured = MobileSplit.initialSize.width
        let width = column ?? (measured > 0 ? measured : 402)
        return max(100, width - 52 - trailing - (atTrailingEdge ? statusCorner : 0))
    }

    /// The unfolded Duo keeps its status (time, signal) in the bar's row at the screen's trailing end; its status bar
    /// is a 2-point strip, where other iPhones' is the row above the bar. About 82 points and its gap, which the bar
    /// reserves and reports nowhere: a header at that edge leaves them, or a long title and its trailing control
    /// overflowed into the bar's "…" menu.
    @MainActor static var statusCorner: CGFloat {
        let status = (UIApplication.shared.connectedScenes.first as? UIWindowScene)?.statusBarManager?.statusBarFrame
        return (status?.height ?? 54) < 20 ? 100 : 0
    }
    let title: String
    /// The column the bar is in (`tabsColumnWidth`).
    var column: CGFloat? = nil
    /// No back pill: the split's detail column, beside the sidebar it would return to.
    var showsBack = true
    /// The trailing control's width (`leadingWidth`).
    var trailingWidth: CGFloat = 44
    /// The branch beside the title (P2: the space's folder's).
    var branch: String? = nil
    /// The bar ends at the screen's trailing edge (the phone, the split's detail column), where `statusCorner` is.
    var atTrailingEdge = true
    /// A tab on the phone (X9b): the title block two lines tall (`TabsTitleBlock`), the subtitle only under a title
    /// that fits on one line.
    var titleBlock = false
    /// The trailing control is a system bar item (a phone tab's mode button): the bar draws its glass. Otherwise the
    /// controls bring their own.
    var trailingGlass = false
    /// A tab on the phone (B7): the title, its subtitle and the host's disc in one glass capsule that opens the tab's
    /// menu (`TabMenuItems`), beside Back's own circle, as Messages heads a conversation. Nil: the title block alone.
    var titleCapsule: TabsTitleCapsule? = nil
    @ViewBuilder var back: Back
    @ViewBuilder var subtitle: Subtitle
    @ViewBuilder var trailing: Trailing

    var body: some ToolbarContent {
        // One item: the title gets what the back pill leaves, whatever the pill says. As two items, the title's room
        // assumed the "‹ 1" badge; a pill naming its screen ("‹ ciphers") and a long title (a Claude tab's prompt)
        // overflowed the bar, which then showed only its "…" menu, the back pill inside it.
        ToolbarItem(placement: .topBarLeading) {
            TabsHeaderLeading(width: Self.leadingWidth(column: column, trailing: trailingWidth, atTrailingEdge: atTrailingEdge),
                              back: showsBack, fills: titleBlock && titleCapsule == nil) {
                if showsBack { back }
                if let titleCapsule {
                    TabsTitleCapsuleView(title: title, capsule: titleCapsule) { subtitle }
                } else if titleBlock {
                    TabsTitleBlock(title: title) { subtitle }
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .padding(.leading, 4)
                } else {
                    titleColumn
                }
            }
        }
        .sharedBackgroundVisibility(.hidden)
        ToolbarItem(placement: .topBarTrailing) { trailing }
            .sharedBackgroundVisibility(trailingGlass ? .automatic : .hidden)
    }

    private var titleColumn: some View {
        VStack(alignment: .leading, spacing: 1) {
            // One text, the branch after the title: an HStack of the two made the bar measure the item wider
            // than it lays it out, and the bar overflowed into its "…" menu.
            SpacesBranchChip.title(title, branch: branch)
                .lineLimit(1)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
            subtitle
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        // The bar's height is fixed: its title grows to xxxLarge, as the system's inline titles do.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .padding(.leading, 4)
    }
}

/// What a title capsule holds besides the title (`TabsScreenHeader.titleCapsule`): the host's disc, the menu a tap
/// opens (nil: no menu, a preview without the stack), and a space's branch after its name (P2).
struct TabsTitleCapsule {
    let glyph: AnyView
    var menu: AnyView?
    var branch: String? = nil
    /// What VoiceOver says a tap opens.
    var hint = "Opens the tab's menu"
    var identifier = "tab-title-capsule"
}

/// A tab's title capsule (B7): the host's disc, then the title over its subtitle (host · folder), one line each, in one
/// glass capsule as wide as they need and no wider than the bar leaves. A tap opens the tab's menu.
struct TabsTitleCapsuleView<Subtitle: View>: View {
    let title: String
    let capsule: TabsTitleCapsule
    @ViewBuilder var subtitle: Subtitle

    var body: some View {
        Group {
            if let menu = capsule.menu {
                Menu { menu } label: { label }
                    .menuStyle(.button)
                    .buttonStyle(.plain)
                    .tint(Color.primary)
                    .accessibilityHint(capsule.hint)
            } else {
                label
            }
        }
        .glassEffect(capsule.menu == nil ? .regular : .regular.interactive(), in: Capsule())
        .contentShape(.hoverEffect, Capsule())
        .hoverEffect(.highlight)
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityIdentifier(capsule.identifier)
    }

    private var label: some View {
        HStack(spacing: 8) {
            capsule.glyph
            VStack(alignment: .leading, spacing: 0) {
                titleText
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .accessibilityAddTraits(.isHeader)
                subtitle
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .padding(.leading, 4)
        .padding(.trailing, 16)
        .frame(minHeight: 44)
        .contentShape(Capsule())
        .accessibilityElement(children: .combine)
    }

    /// The title, a space's branch after it as one text (truncating as one line, `SpacesBranchChip.title`).
    private var titleText: Text {
        guard let branch = capsule.branch else { return Text(title) }
        return Text("\(Text(title))  \(Text(branch).font(.caption.weight(.semibold)).foregroundStyle(.secondary))")
    }
}

/// A tab's title on the phone (B7): two lines tall, top-aligned, subheadline semibold. A title that fits on one line
/// keeps the subtitle (host · folder) under it; a longer one takes both lines and the subtitle goes (the host is the
/// glyph beside Back). Only the title decides: the subtitle truncates in what the title leaves.
struct TabsTitleBlock<Subtitle: View>: View {
    let title: String
    @ViewBuilder var subtitle: Subtitle
    /// Two of the title's lines.
    @ScaledMetric(relativeTo: .subheadline) private var height: CGFloat = 40

    var body: some View {
        ViewThatFits(in: .horizontal) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                    .lineLimit(1)
                    .accessibilityAddTraits(.isHeader)
                TabsOfferedWidth {
                    subtitle
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Text(title)
                .lineLimit(2, reservesSpace: true)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
        }
        .font(.subheadline.weight(.semibold))
        .frame(minHeight: height, alignment: .topLeading)
    }
}

/// Its content at the width it is offered and never wider; asked for its ideal width (`ViewThatFits`' measure), none.
/// So a subtitle under a title neither widens the title's column nor decides whether the title fits.
struct TabsOfferedWidth: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let content = subviews.first else { return .zero }
        guard let width = proposal.width, width.isFinite else {
            return CGSize(width: 0, height: content.sizeThatFits(.unspecified).height)
        }
        let size = content.sizeThatFits(ProposedViewSize(width: width, height: nil))
        return CGSize(width: min(size.width, width), height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, anchor: .topLeading, proposal: ProposedViewSize(width: bounds.width, height: nil))
    }
}

/// The back pill at its own width, then the title column in what is left of `width`, 12 points after it (the gap the bar
/// leaves between items): a long title or folder truncates instead of widening the item past the bar.
struct TabsHeaderLeading: Layout {
    let width: CGFloat
    /// Whether the first subview is the back pill; without it the title column is the only one.
    var back = true
    /// The title column is offered all the room left, not its ideal width (`TabsTitleBlock`, whose subtitle may be
    /// wider than its title).
    var fills = false
    static let spacing: CGFloat = 12

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let (back, title) = sizes(subviews, offered: proposal.width)
        return CGSize(width: offset(back) + title.width, height: max(back.height, title.height))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let (back, title) = sizes(subviews, offered: bounds.width)
        if self.back, let pill = subviews.first {
            pill.place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading, proposal: ProposedViewSize(back))
        }
        guard let column = titleColumn(subviews) else { return }
        column.place(at: CGPoint(x: bounds.minX + offset(back), y: bounds.midY), anchor: .leading,
                     proposal: ProposedViewSize(width: title.width, height: nil))
    }

    private func titleColumn(_ subviews: Subviews) -> LayoutSubview? {
        subviews.count > (back ? 1 : 0) ? subviews[subviews.count - 1] : nil
    }

    /// Where the title column starts: after the pill and the bar's gap.
    private func offset(_ back: CGSize) -> CGFloat { self.back ? back.width + Self.spacing : 0 }

    /// `offered`: what the bar proposes, when it is less than `width`. The unfolded Duo's status sits in the bar's row
    /// beside the split's detail column, and the bar keeps its items clear of it without saying how wide it is.
    private func sizes(_ subviews: Subviews, offered: CGFloat?) -> (back: CGSize, title: CGSize) {
        let back = self.back ? subviews.first?.sizeThatFits(.unspecified) ?? .zero : .zero
        guard let column = titleColumn(subviews) else { return (back, .zero) }
        let limit = offered.map { $0.isFinite && $0 > 0 ? min($0, width) : width } ?? width
        let room = max(0, limit - offset(back))
        let ideal = column.sizeThatFits(.unspecified).width
        // A point of slack: a title of mixed fonts (P2's name and branch) measured a fraction wider than it drew, and
        // truncated to "…" at exactly its ideal width.
        let title = column.sizeThatFits(ProposedViewSize(width: fills ? room : min(ideal + 1, room), height: nil))
        // A fixed-size subtitle (the pane switcher's menu) may answer wider than offered: the item still stops at `width`.
        return (back, CGSize(width: min(title.width, room), height: title.height))
    }
}

extension EnvironmentValues {
    /// The width of the column a screen is in: the split's sidebar or detail (`MobileSplit`), else the window's (an iPad
    /// window may be narrower than its screen); nil before the window is measured, which reads the screen's.
    @Entry var tabsColumnWidth: CGFloat? = nil
    /// The split's detail column: its tab has no back pill, the sidebar beside it is where Back went.
    @Entry var tabsSplitDetail = false
    /// The tab the split's detail column shows: the sidebar's row for it is marked.
    @Entry var tabsShownTab: TabRef? = nil
    /// The split's sidebar is narrower than a phone (`MobileSplit.narrow`).
    @Entry var tabsNarrowSidebar = false
    /// The split's columns: a tab row opens its tab in the detail column (`TabsTabLink`); nil pushes it.
    @Entry var tabsSelectTab: ((TabRef) -> Void)? = nil
    /// The iPad split's detail column: its tab's header carries the sidebar button (`TabsSidebarPill`).
    @Entry var tabsSidebarToggle: TabsSidebarToggle? = nil
    /// The iPad split's detail column: its tab has the strip above it (`PadStrip`) instead of the header and capsule,
    /// the modes' context row under it, and Commits beside its pane (`TabScreen`).
    @Entry var tabsPadStrip = false
    /// The iPad split's sidebar (`PadSidebar`): Spaces is the tree alone, a space's row shows its tab beside the sidebar
    /// (`tabsSelectSpace`), the host's glyph shows its stats in a popover.
    @Entry var spacesSidebar = false
    /// The iPad sidebar: a space's row selects it (its tab opens in the detail column); nil pushes the space's tabs.
    @Entry var tabsSelectSpace: ((SpaceRef) -> Void)? = nil
    /// The space whose tab the detail column shows: the sidebar marks its row.
    @Entry var tabsShownSpace: SpaceRef? = nil
    /// What a tab's menu (`TabHeaderMenu`) acts through: the Tabs actions (Rename, Close, Detach, Terminate) and the
    /// host's stats sheet; nil offers neither.
    @Entry var tabsNavigator: SpacesNavigator? = nil
}

/// The iPad split's sidebar, as the tab's header sees it: whether it is hidden, and what hides or shows it.
struct TabsSidebarToggle {
    var hidden: Bool
    var toggle: () -> Void
}

/// The iPad split's sidebar button, where the stack's back pill would be (as iPadOS puts its sidebar button at the
/// leading edge of the detail's bar): hides the sidebar so the tab takes the window, and shows it again. It carries
/// the needs-you count as the back pill does, in both states: a badge that came and went with the sidebar animated the
/// pill's width and showed half a badge for frames.
struct TabsSidebarPill: View {
    let toggle: TabsSidebarToggle
    let needsYou: Int

    var body: some View {
        TabsHeaderPill(trailing: 12, action: toggle.toggle) {
            HStack(spacing: 5) {
                Image(systemName: "sidebar.leading")
                if needsYou > 0 { TabsCountBadge(label: "\(needsYou)") }
            }
        }
        .accessibilityLabel(toggle.hidden ? "Show sidebar" : "Hide sidebar")
        .accessibilityValue(needsYou > 0 ? "\(needsYou) \(needsYou == 1 ? "conversation needs" : "conversations need") you" : "")
    }
}

/// The back pill's count of conversations that need the user, as a badge (Messages' unread count).
struct TabsCountBadge: View {
    let label: String
    @ReduceMotion private var reduceMotion

    var body: some View {
        Text(label)
            .font(.footnote.weight(.bold))
            .monospacedDigit()
            .foregroundStyle(Color.onAccent)
            // The number rolls as conversations come to need the user and leave it.
            .contentTransition(reduceMotion ? .opacity : .numericText(value: Double(label) ?? 0))
            .padding(.horizontal, 6)
            .frame(minWidth: 20, minHeight: 20)
            .background(Color.dispatchPink, in: Capsule())
            .animation(.snappy(duration: 0.25), value: label)
    }
}

/// A tab row's link: on the phone it pushes the tab; in the split it opens it beside the sidebar. A push from the
/// sidebar (which the split moves to the detail column) slid the sidebar off and back for every row tapped.
struct TabsTabLink<Label: View>: View {
    let tab: TabRef
    @ViewBuilder var label: Label
    @Environment(\.tabsSelectTab) private var select

    var body: some View {
        Group {
            if let select {
                Button { select(tab) } label: { label }
            } else {
                NavigationLink(value: TabsRoute.tab(tab)) { label }
            }
        }
        .tabsRowHover()
    }
}

extension View {
    /// A list row under the pointer (an iPad's trackpad or mouse): the system's highlight in a rounded rectangle
    /// across the row, as a list cell gets, which the plain buttons and links of the rows' stacks do not.
    func tabsRowHover() -> some View {
        contentShape(.hoverEffect, RoundedRectangle(cornerRadius: 12, style: .continuous))
            .hoverEffect(.highlight)
    }
}

/// Its content at its own width up to `max`, truncating past it: under a `fixedSize()` (the bar's items, the header
/// pills), `.frame(maxWidth:)` still lays the text out at its full width, past the frame.
struct TabsCappedWidth: Layout {
    let max: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let content = subviews.first else { return .zero }
        let size = content.sizeThatFits(ProposedViewSize(width: width(content), height: nil))
        return CGSize(width: Swift.min(size.width, max), height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let content = subviews.first else { return }
        content.place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading,
                      proposal: ProposedViewSize(width: width(content), height: nil))
    }

    private func width(_ content: LayoutSubview) -> CGFloat { Swift.min(content.sizeThatFits(.unspecified).width, max) }
}

/// "mba2 · ~/src/app": the host in its tint, a path in mono (M2c, M4a).
struct TabsHostPath: View {
    let host: TabsHost
    let path: String?
    var trailing: String? = nil
    var mono = true
    /// The whole path, when `path` is only the folder's name: what VoiceOver reads instead.
    var full: String? = nil
    @ScaledMetric(relativeTo: .caption2) private var monoSize: CGFloat = 11.5

    var body: some View {
        var text = AttributedString(host.name)
        text.foregroundColor = host.tint
        if let path {
            text += AttributedString(" · ")
            var part = AttributedString(path)
            if mono { part.font = .system(size: monoSize, design: .monospaced) }
            text += part
        }
        if let trailing { text += AttributedString(" · " + trailing) }
        return Text(text)
            .accessibilityLabel(([host.name, full ?? path, trailing] as [String?]).compactMap { $0 }.joined(separator: ", "))
    }
}

extension View {
    /// Interactive circular Liquid Glass button or menu chrome with pointer hover highlight.
    func tabsGlassCircle(tinted: Bool = false) -> some View {
        buttonStyle(.plain)
            .glassEffect(tinted ? .regular.tint(.dispatchPink).interactive() : .regular.interactive(), in: Circle())
            .contentShape(.hoverEffect, Circle())
            .hoverEffect(.highlight)
    }
}

/// Standard circular Liquid Glass symbol button used across Mobile headers, rails, and toolbars.
struct TabsGlassDiscButton: View {
    let symbol: String
    let label: String
    var tinted = false
    var size: CGFloat = 44
    var font: Font = .body.weight(.semibold)
    var tint: Color? = nil
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(font)
                .foregroundStyle(tint ?? (tinted ? Color.onAccent : .primary))
                .frame(width: size, height: size)
                .contentShape(Circle())
        }
        .tabsGlassCircle(tinted: tinted)
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityLabel(label)
    }
}

/// Standard 44×44 circular Liquid Glass ellipsis menu button for pushed screens.
struct TabsMoreMenu<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        Menu {
            content()
        } label: {
            Image(systemName: "ellipsis")
                .font(.body.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
        .frame(width: 44, height: 44)
        .tabsGlassCircle()
        .accessibilityLabel("More")
    }
}

extension View {
    /// A pushed screen with its own header items (`TabsScreenHeader`): the system back button gives way to the back
    /// pill and the edge swipe still goes back. No tab bar: the one stack holds the tab bar (`MobileRoot`), so a push
    /// covers it as UIKit pushes do (`toolbar(.hidden, for: .tabBar)` dropped it a frame early on push and left the root
    /// without it for about 25 frames on pop; SwiftUI's hosting controllers ignore `hidesBottomBarWhenPushed`).
    /// `swipeBack` false: a screen that asks before it goes (unsaved edits).
    func tabsPushedScreen(swipeBack: Bool = true) -> some View {
        navigationBarBackButtonHidden(true)
            .navigationBarTitleDisplayMode(.inline)
            .background(TabsSwipeBack(allowed: swipeBack))
            .background(Color.canvas)
    }
}

/// Hiding the back button turns off UIKit's edge swipe back; this keeps it on for the stack it is in.
struct TabsSwipeBack: UIViewControllerRepresentable {
    var allowed = true

    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) { controller.allowed = allowed }

    final class Controller: UIViewController, UIGestureRecognizerDelegate {
        var allowed = true

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            guard let navigation = navigationController, let gesture = navigation.interactivePopGestureRecognizer else { return }
            gesture.isEnabled = true
            gesture.delegate = self
        }

        func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
            allowed && (navigationController?.viewControllers.count ?? 0) > 1
        }
    }
}
