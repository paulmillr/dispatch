import DispatchCore
import SwiftUI
import UIKit

/// A reply's Markdown tables on the iPhone (docs/ios.md, Chat, Tables): drawn in the bubble at the chat's text size,
/// scrolling sideways with a fade on the side that has more (`ChatInlineTable`), and opened whole in `ChatTablesViewer`
/// from the table's expand button (shown only while it does not fit) or the bubble's View Table(s).
enum ChatTables {
    /// A table as its Markdown cells, row by row (the header first), and how its columns align
    /// (`ChatMarkdownBlock.columnAlignments`).
    struct Table: Equatable {
        let rows: [[String]]
        let alignments: [ChatMarkdownBlock.TableAlignment]

        init(rows: [[String]], declared: [ChatMarkdownBlock.TableAlignment] = []) {
            self.rows = rows
            alignments = ChatMarkdownBlock.columnAlignments(rows, declared: declared, columns: rows.map(\.count).max() ?? 0)
        }
    }

    /// The reply's tables, in order; kept by text, as a thread asks again whenever its bubbles draw.
    @MainActor static func tables(in text: String) -> [Table] {
        guard text.contains("|") else { return [] }
        if let kept = cache[text] { return kept }
        let found = ChatMarkdownBlock.parse(TextRendering.rich(text).text).compactMap { block -> Table? in
            if case .table(let rows) = block.kind { return Table(rows: rows, declared: block.alignments) }
            return nil
        }
        if cache.count >= 128 { cache.removeAll() }
        cache[text] = found
        return found
    }
    @MainActor private static var cache: [String: [Table]] = [:]

    /// A table's cells as they read (Markdown resolved), to tell which of a reply's tables an inline one is.
    static func plain(_ table: Table) -> [[String]] {
        table.rows.map { row in row.map { String(MobileChatMarkdown.text($0).characters) } }
    }
    static func plain(_ rows: [[AttributedString]]) -> [[String]] { rows.map { row in row.map { String($0.characters) } } }

    /// What Copy puts on the pasteboard: the cells as they read, a tab between and a line per row (pastes into a sheet).
    static func copied(_ table: Table) -> String {
        plain(table).map { $0.joined(separator: "\t") }.joined(separator: "\n")
    }

    /// The menu's item for a reply with `count` tables; none without one.
    static func menuTitle(_ count: Int) -> String? { count == 0 ? nil : count == 1 ? "View Table" : "View Tables" }
}

extension EnvironmentValues {
    /// Opens the viewer at the reply's table that reads as these cells (`ChatTables.plain`); set by the thread for an
    /// agent's bubble, nil elsewhere (no expand button).
    @Entry var chatOpenTable: (@MainActor @Sendable ([[String]]) -> Void)? = nil
}

/// A table in an agent's bubble: the chat's text size, its header row semibold over a rule; wider than the bubble it
/// scrolls sideways, fades on the side with more to see, and shows the expand button, which opens it whole.
struct ChatInlineTable: View {
    let rows: [[AttributedString]]
    var alignments: [ChatMarkdownBlock.TableAlignment] = []
    @Environment(\.chatTypography) private var typography
    @Environment(\.chatPalette) private var palette
    @Environment(\.chatOpenTable) private var open
    @State private var overflow = Overflow()

    struct Overflow: Equatable {
        var wider = false, leading = false, trailing = false
    }

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            ChatTableGrid(rows: rows, alignments: alignments, hairline: palette.hairline)
                .font(typography.body)
                // Room for the expand button over the header's last cell.
                .padding(.trailing, overflow.wider && open != nil ? 36 : 0)
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .onScrollGeometryChange(for: Overflow.self, of: { geometry in
            let end = geometry.contentSize.width - geometry.containerSize.width
            return Overflow(wider: end > 1, leading: geometry.contentOffset.x > 1, trailing: geometry.contentOffset.x < end - 1)
        }) { _, new in overflow = new }
        .mask {
            HStack(spacing: 0) {
                LinearGradient(colors: [.clear, .black], startPoint: .leading, endPoint: .trailing)
                    .frame(width: overflow.leading ? 18 : 0)
                Color.black
                LinearGradient(colors: [.black, .clear], startPoint: .leading, endPoint: .trailing)
                    .frame(width: overflow.trailing ? 28 : 0)
            }
        }
        .overlay(alignment: .topTrailing) {
            if overflow.wider, let open {
                Button { open(ChatTables.plain(rows)) } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .font(.footnote.weight(.semibold))
                        .frame(width: 30, height: 30)
                        .background(.regularMaterial, in: Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("View table")
                .accessibilityIdentifier("chat-table-expand")
            }
        }
    }
}

/// A table's cells in a grid, in tabular digits: the header row semibold over a hairline, fainter ones between the
/// other rows and between columns (the Mac's rhythm); each column aligned as `alignments` says (numbers on the right);
/// a short row gets empty cells. `squashed`: only the header shows, the other rows kept at no height so the columns keep
/// the widths they give (the viewer's pinned header, `ChatTablePage`).
struct ChatTableGrid: View {
    let rows: [[AttributedString]]
    var alignments: [ChatMarkdownBlock.TableAlignment] = []
    let hairline: Color
    var squashed = false
    /// The lines between rows (after the header's) and columns.
    static let faint = 0.45

    var body: some View {
        let columns = rows.map(\.count).max() ?? 0
        Grid(alignment: .leading, horizontalSpacing: 0, verticalSpacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                GridRow {
                    ForEach(0..<columns, id: \.self) { column in
                        let last = column == columns - 1
                        Text(column < row.count ? row[column] : "")
                            .fontWeight(index == 0 ? .semibold : nil)
                            .fixedSize()
                            .padding(.leading, column > 0 ? 8 : 0)
                            .padding(.trailing, last ? 0 : 8)
                            .padding(.vertical, 4)
                            // The column's width, so the line between columns stands at its edge, not the text's.
                            .frame(maxWidth: .infinity, alignment: alignment(column))
                            .overlay(alignment: .trailing) {
                                if !last { Rectangle().fill(hairline.opacity(Self.faint)).frame(width: 1) }
                            }
                    }
                }
                .frame(height: squashed && index > 0 ? 0 : nil)
                .clipped()
                .accessibilityHidden(squashed)
                if index < rows.count - 1, !squashed {
                    Rectangle().fill(index == 0 ? hairline : hairline.opacity(Self.faint)).frame(height: 1)
                        .gridCellUnsizedAxes(.horizontal)
                }
            }
        }
        .monospacedDigit()
    }

    private func alignment(_ column: Int) -> Alignment {
        switch column < alignments.count ? alignments[column] : .leading {
        case .center: .center
        case .trailing: .trailing
        case .leading, .unstated: .leading
        }
    }
}

/// What the thread opens: a reply's tables and the one to show first.
struct ChatTablesShown: Identifiable {
    let id = UUID()
    let tables: [ChatTables.Table]
    let start: Int
}

/// A reply's tables, one per page, full screen (turning the phone gives the landscape width): each scrolls both ways
/// with its header pinned, pinch zooms the text; Copy copies the shown table. Upright: Close (an xmark) and Copy in the
/// navigation bar, ‹ 2 of 3 › on glass at the bottom with more than one table, within a thumb's reach. On its side (compact height),
/// as a file preview is (`MobileLandscape`): no navigation bar and nothing over the table, which takes the whole
/// height; Close, ‹ 2 of 3 › and Copy stand in a rail just clear of the Dynamic Island, the table running into the
/// other side's inset. A swipe goes between tables too, once a table is scrolled to its edge or fits.
struct ChatTablesViewer: View {
    let tables: [ChatTables.Table]
    @State var page: Int
    @State private var zoom: CGFloat = 1
    /// The safe area's insets (the camera's side, the home indicator), read before the pages ignore them.
    @State private var sides = EdgeInsets()
    /// The scene's orientation: which side the island, and so the rail, is on (`MobileLandscape.railEdge`).
    @State private var orientation = UIInterfaceOrientation.unknown
    @GestureState private var pinch: CGFloat = 1
    @Environment(\.dismiss) private var dismiss
    @Environment(\.verticalSizeClass) private var vertical
    /// An iPhone on its side.
    private var sideways: Bool { vertical == .compact }
    static let zooms: ClosedRange<CGFloat> = 0.6...2.5

    var body: some View {
        let leading = MobileLandscape.railEdge(orientation) == .leading
        // One structure upright and on its side, so turning the phone keeps the shown table.
        NavigationStack {
            HStack(spacing: sideways ? MobileLandscape.railGap : 0) {
                if sideways && leading { rail }
                pages
                if sideways && !leading { rail }
            }
            .padding(leading ? .leading : .trailing, sideways ? MobileLandscape.railInset(island: island) : 0)
            .ignoresSafeArea(.container, edges: sideways ? [.horizontal, .bottom] : .horizontal)
            .background { GeometryReader { proxy in Color.clear.onChange(of: proxy.safeAreaInsets, initial: true) { _, new in sides = new } } }
            .background { MobileOrientationReader { orientation = $0 } }
            .overlay(alignment: .bottom) { if !sideways && tables.count > 1 { pager.padding(.bottom, 12) } }
            .simultaneousGesture(MagnifyGesture()
                .updating($pinch) { value, state, _ in state = value.magnification }
                .onEnded { zoom = Self.zooms.clamped(zoom * $0.magnification) })
            .navigationTitle(Self.title(page: page, of: tables.count))
            .navigationBarTitleDisplayMode(.inline)
            .toolbarVisibility(sideways ? .hidden : .visible, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Close", systemImage: "xmark") { dismiss() } }
                ToolbarItem(placement: .primaryAction) {
                    Button("Copy", systemImage: "doc.on.doc") { copy() }
                }
            }
        }
        .accessibilityIdentifier("chat-tables-viewer")
    }

    /// How deep the island reaches in from its side (`MobileLandscape.island`): the deeper side inset.
    private var island: CGFloat { max(sides.leading, sides.trailing, sides.top) }

    /// The tables side by side, a page each. A SwiftUI paging scroll view rather than a page-style `TabView`, whose
    /// UIKit collection view adds the safe area to its own content inset (ignoring `ignoresSafeArea`), so on its side
    /// the page is off by the camera's inset.
    private var pages: some View {
        ScrollView(.horizontal) {
            LazyHStack(spacing: 0) {
                ForEach(tables.indices, id: \.self) { index in
                    // Upright the tables start inside the safe area's sides and scroll under them, with room under the
                    // last row for the pager; on their side they start clear of the rail, or of the far side's corner
                    // (`contentInset`), and scroll under that side and the home indicator.
                    ChatTablePage(table: tables[index], scale: Self.zooms.clamped(zoom * pinch),
                                  sides: sideways ? farSide : sides,
                                  foot: !sideways && tables.count > 1 ? 64 : 0)
                        .containerRelativeFrame([.horizontal, .vertical])
                }
            }
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.paging)
        .scrollIndicators(.hidden)
        .scrollPosition(id: Binding { page } set: { if let shown = $0 { page = shown } })
        .ignoresSafeArea(.container, edges: [.horizontal, .bottom])
    }

    /// On its side: the far side's inset (the rail's side has the rail's gap) and the home indicator's.
    private var farSide: EdgeInsets {
        let railLeading = MobileLandscape.railEdge(orientation) == .leading
        return EdgeInsets(top: 0, leading: railLeading ? 0 : MobileLandscape.contentInset, bottom: sides.bottom,
                          trailing: railLeading ? MobileLandscape.contentInset : 0)
    }

    private func copy() { UIPasteboard.general.string = ChatTables.copied(tables[page]) }

    /// ‹ 2 of 3 › upright: the previous and next tables, on glass over the table's foot.
    private var pager: some View {
        HStack(spacing: 4) {
            previous.frame(width: 40, height: 40)
            count
            next.frame(width: 40, height: 40)
        }
        .font(.body.weight(.semibold))
        .padding(.horizontal, 6)
        .tint(.primary)
        .glassEffect(.regular.interactive(), in: Capsule())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-tables-pager")
    }

    /// On its side, the island's rail (a file preview's): Close at its head, ‹ 2 of 3 › with more than one table, Copy at
    /// its foot, each a glass disc.
    private var rail: some View {
        VStack(spacing: 8) {
            disc("xmark", label: "Close") { dismiss() }
            Spacer(minLength: 0)
            if tables.count > 1 {
                disc("chevron.left", label: "Previous Table") { withAnimation { page -= 1 } }.disabled(page == 0)
                count
                disc("chevron.right", label: "Next Table") { withAnimation { page += 1 } }.disabled(page == tables.count - 1)
                Spacer(minLength: 0)
            }
            disc("doc.on.doc", label: "Copy") { copy() }
        }
        .frame(width: MobileLandscape.railWidth)
        .frame(maxHeight: .infinity)
        .padding(.vertical, MobileLandscape.railMargin)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("chat-tables-rail")
    }

    private var previous: some View {
        Button { withAnimation { page -= 1 } } label: { Image(systemName: "chevron.left").frame(maxWidth: .infinity, maxHeight: .infinity) }
            .disabled(page == 0)
            .accessibilityLabel("Previous Table")
    }

    private var next: some View {
        Button { withAnimation { page += 1 } } label: { Image(systemName: "chevron.right").frame(maxWidth: .infinity, maxHeight: .infinity) }
            .disabled(page == tables.count - 1)
            .accessibilityLabel("Next Table")
    }

    /// "2 of 3", which the title says upright; VoiceOver hears it there and as the buttons' place.
    private var count: some View {
        Text("\(page + 1) of \(tables.count)").font(.subheadline.monospacedDigit()).foregroundStyle(.secondary)
            .accessibilityHidden(true)
    }

    /// A rail's disc, as a file preview's: a 44-point glass circle.
    private func disc(_ symbol: String, label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.body.weight(.semibold))
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: Circle())
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityLabel(label)
    }

    static func title(page: Int, of count: Int) -> String { count > 1 ? "Table \(page + 1) of \(count)" : "Table" }
}

/// One table in the viewer: its grid in both directions, the header row pinned over it at the top, moving sideways with
/// the grid (a copy of the grid whose other rows take no height, so its columns line up).
private struct ChatTablePage: View {
    let table: ChatTables.Table
    let scale: CGFloat
    /// The safe area's sides: the table starts inside them when unscrolled and scrolls under them, never cut off there.
    let sides: EdgeInsets
    /// Room after the last row for the viewer's capsule over the table's foot.
    var foot: CGFloat = 0
    @Environment(\.chatPalette) private var palette
    @State private var offset = CGPoint.zero

    var body: some View {
        let cells = table.rows.map { row in row.map { MobileChatMarkdown.text($0) } }
        let font = Font.system(size: (UIFont.preferredFont(forTextStyle: .body).pointSize * scale).rounded())
        ScrollView([.horizontal, .vertical]) {
            ChatTableGrid(rows: cells, alignments: table.alignments, hairline: palette.hairline).font(font).padding(16)
                .padding(.leading, sides.leading).padding(.trailing, sides.trailing).padding(.bottom, foot + sides.bottom)
        }
        .scrollBounceBehavior(.basedOnSize)
        // Edge to edge in landscape: the table starts clear of the camera's side and the home indicator (`sides`) but
        // scrolls under them.
        .ignoresSafeArea(.container, edges: [.horizontal, .bottom])
        .onScrollGeometryChange(for: CGPoint.self, of: { $0.contentOffset }) { _, new in offset = new }
        .overlay(alignment: .topLeading) {
            if offset.y > 1 {
                ChatTableGrid(rows: cells, alignments: table.alignments, hairline: palette.hairline, squashed: true).font(font)
                    .padding(.horizontal, 16).padding(.leading, sides.leading).padding(.top, 8).padding(.bottom, 4)
                    .offset(x: -offset.x)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.bar)
                    .overlay(alignment: .bottom) { Rectangle().fill(palette.hairline).frame(height: 1) }
                    .clipped()
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
        }
        .accessibilityIdentifier("chat-table-page")
    }
}

private extension ClosedRange where Bound == CGFloat {
    func clamped(_ value: CGFloat) -> CGFloat { Swift.min(Swift.max(value, lowerBound), upperBound) }
}
