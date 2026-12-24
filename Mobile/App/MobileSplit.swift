import SwiftUI
import UIKit

/// Wide windows (the unfolded iPhone Duo, an iPad): Spaces and Agents, as on the phone, in a sidebar column, and the
/// tab they open in a detail column beside them instead of over them (`SpacesNavigator.SplitPath`). Folded, on every
/// other iPhone, and in a narrow iPad window (Slide Over, a third), the window is the one stack it always was
/// (`MobileRoot`).
enum MobileSplit {
    /// Whose rules lay the window out: the phone's (the unfolded Duo, with its fold and postures) or the iPad's (the
    /// system's sidebar width). By idiom, not by size: the two overlap (an 820 point wide window is a Duo-like laptop on
    /// a phone and a full-screen iPad Air upright), and the Duo's numbers stay as they are.
    enum Device {
        case phone, pad

        @MainActor static var current: Device { UIDevice.current.userInterfaceIdiom == .pad ? .pad : .phone }
    }

    /// Both sides at least this: the unfolded Duo (669 × 951 points, either way up) splits; its cover screen (466 wide)
    /// and every iPhone in landscape (at most 440 high) do not. The window's size, not its size class: the system's
    /// split views collapse in a compact width, which the unfolded Duo may report.
    static let minimum: CGFloat = 600

    static func applies(to size: CGSize, device: Device = .phone) -> Bool {
        switch device {
        case .phone: min(size.width, size.height) >= minimum
        case .pad: size.width >= padMinimumWidth
        }
    }

    /// The iPad's sidebar: what `UISplitViewController` gives its double-column primary (measured on iPadOS 27: 320
    /// points in every full-screen iPad either way up and in a 13-inch's two thirds; the window less 448 between 728 and
    /// 768 wide, 296 on an iPad mini upright). Not the rest of the window: on a 13-inch in landscape that was 970 points.
    static let padSidebar: CGFloat = 320
    /// The iPad's sidebar folded (`PadRail`): 44-point discs with room for a space's name under them.
    static let padRail: CGFloat = 84
    /// What the system keeps for the detail column while it narrows the sidebar.
    static let padDetailReserve: CGFloat = 448
    /// The iPad sidebar's narrowest: the system's own narrowest tiled sidebar (its width at 728 points), and what the
    /// sidebar's bar needs beside iPadOS's window controls, which a window that narrow always has (the tree and sort
    /// capsule and Edit went into the bar's overflow menu at the phone's 250).
    static let padNarrowestSidebar: CGFloat = 280
    /// The iPad tab's narrowest: the narrowest iPhone iOS 26 runs on (375 points), so the tab still lays out as on a
    /// phone.
    static let padNarrowestTab: CGFloat = 375
    /// An iPad splits once both columns fit at their narrowest (655.5 points). Below 728 the system stops tiling (its
    /// sidebar only overlays); the split goes on down to here. iPadOS 27's own windows (Window Controls, Move & Resize,
    /// measured): every full-screen iPad, the top halves (744 × 561.5 on a mini upright, 1210 × 486 on an 11-inch on
    /// its side) and a 13-inch's half on its side (683 × 909, a 280-point sidebar beside a 402.5-point tab) split; the
    /// other halves (375 on a mini upright to 600 on an 11-inch on its side), thirds and Slide Over (375) stack, where
    /// the window is compact and the stack is exactly the iPhone's. By width alone, as the system's split view decides:
    /// the short windows are the wide ones, where the tab beside the list beats the list across it.
    static var padMinimumWidth: CGFloat { padNarrowestSidebar + 0.5 + padNarrowestTab }

    /// What the tab would keep in laptop posture (taller than wide, the fold across): a phone's width, between the
    /// iPhone 17's 402 points and the Air's 420, so its terminal and chat lay out as on the phone.
    static let laptopTab: CGFloat = 405
    /// The sidebar's narrowest: the narrow sidebar's tab bar (glyphs only) and rows still fit.
    static let narrowestSidebar: CGFloat = 250
    /// The sidebar in book posture: the iPad's (`padSidebar`), so the tab gets the rest of the window across the fold.
    static let bookSidebar: CGFloat = 320

    /// The sidebar, the gap after it (the hairline, or the fold) and the tab's column, across `width`.
    struct Columns: Equatable {
        var sidebar: CGFloat
        var gap: CGFloat
        var tab: CGFloat

        /// What the iPad's sidebar takes before the tab, in each of its forms.
        func leading(_ form: PadSidebarForm) -> CGFloat {
            switch form {
            case .full: sidebar + gap
            case .rail: padRail + gap
            case .hidden: 0
            }
        }
    }

    /// Laptop posture (taller than wide, the fold across both columns whatever they do): the tab keeps a phone's
    /// width (263-point sidebar unfolded). Book posture (wider than tall): the iPad's 320-point sidebar (`bookSidebar`)
    /// and the tab across the fold (631 points of the Duo's 951), never wider than the fold's side leaves it. `fold` is
    /// where the fold runs in the columns' space (`MobileFoldReader`: the division region's middle, off centre on the
    /// Duo, 517.5 of 951 points held one way); without one the halves meet in the middle.
    ///
    /// On an iPad (`Device.pad`) the posture and the fold do not apply: the sidebar takes the system's width
    /// (`padSidebar`, less as the window narrows, never under `padNarrowestSidebar`) either way up, the tab the rest.
    static func columns(width: CGFloat, height: CGFloat, fold: CGFloat? = nil, device: Device = .phone) -> Columns {
        if device == .pad {
            let sidebar = min(padSidebar, max(padNarrowestSidebar, (width - padDetailReserve).rounded(.down)))
            return Columns(sidebar: sidebar, gap: 0.5, tab: max(0, width - sidebar - 0.5))
        }
        if height > width {
            let sidebar = max(narrowestSidebar, (width - 0.5 - laptopTab).rounded(.down))
            return Columns(sidebar: sidebar, gap: 0.5, tab: max(0, width - sidebar - 0.5))
        }
        let line = fold.flatMap { $0 >= narrowestSidebar && width - $0 >= narrowestSidebar ? $0 : nil } ?? width / 2
        let sidebar = min(bookSidebar, line - 0.25)
        return Columns(sidebar: sidebar, gap: 0.5, tab: width - sidebar - 0.5)
    }

    static func sidebarWidth(for size: CGSize, device: Device = .phone) -> CGFloat {
        columns(width: size.width, height: size.height, device: device).sidebar
    }

    /// A sidebar narrower than a phone (laptop posture): its tab bar shows glyphs only, which labelled crowded each
    /// other under 283 points, and Agents' rows put their host first. Never on an iPad: its sidebar is 280 at the
    /// least, where the labels fit, and the narrow rows cost a full-screen mini (296) every tab's name.
    static func narrow(sidebar width: CGFloat, device: Device = .phone) -> Bool { device == .phone && width < 300 }

    /// The window's size before the first layout measures it, so a launch on the unfolded screen does not draw the
    /// stack for a frame first: the scene's own bounds, not its screen's (an iPad window in Split View, Slide Over or
    /// Stage Manager is smaller than the screen, and the screen's size drew the split for a frame before the stack).
    @MainActor static var initialSize: CGSize {
        guard let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene else { return .zero }
        let bounds = scene.effectiveGeometry.coordinateSpace.bounds.size
        return bounds.width > 0 ? bounds : scene.screen.bounds.size
    }
}

/// Where the screen folds down its height, for the split's columns: the middle of the system's division region
/// (iOS 27.1, the unfolded Duo's hinge; inactive while it lies flat, a crease all the same) in this view's space,
/// else the window's middle there, with the space's size. Reported after layout, once per change.
struct MobileFoldReader: UIViewRepresentable {
    let changed: (CGSize, CGFloat) -> Void

    func makeUIView(context: Context) -> Probe {
        let probe = Probe()
        probe.isUserInteractionEnabled = false
        return probe
    }

    func updateUIView(_ probe: Probe, context: Context) {
        probe.changed = changed
        probe.report()
    }

    final class Probe: UIView {
        var changed: ((CGSize, CGFloat) -> Void)?
        private var last: (CGSize, CGFloat)?

        override func layoutSubviews() {
            super.layoutSubviews()
            report()
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            report()
        }

        func report() {
            guard let window, bounds.width > 0 else { return }
            var fold = convert(CGPoint(x: window.bounds.midX, y: 0), from: window).x
            if #available(iOS 27.1, *),
               let region = reservedRegions(kind: .division, options: .includeInactive).first(where: { $0.frame.height > $0.frame.width }) {
                fold = region.frame.midX
            }
            guard last.map({ $0.0 != bounds.size || $0.1 != fold }) ?? true else { return }
            last = (bounds.size, fold)
            let size = bounds.size
            // After this layout pass: the split's state changes with it, not during SwiftUI's update.
            DispatchQueue.main.async { [weak self] in self?.changed?(size, fold) }
        }
    }
}

/// The split's detail column: the tab last on the path, on its own stack for what it pushes (space details, message
/// details, a diff); before any tab is open, where to find one.
struct MobileSplitDetail: View {
    @Bindable var navigator: SpacesNavigator
    let content: TabsContent
    let hostViews: SpacesHostViews

    var body: some View {
        NavigationStack(path: Binding(get: { navigator.splitPath.detail }, set: { navigator.setDetail($0) })) {
            Group {
                if let tab = navigator.splitPath.tab {
                    TabScreen(model: navigator.model, ref: tab, path: $navigator.path, content: content)
                        .environment(\.tabsSplitDetail, true)
                        .id(tab)
                } else {
                    ContentUnavailableView {
                        Label("No tab open", systemImage: "square.on.square")
                    } description: {
                        Text("Open a tab in Spaces, or a conversation in Agents.")
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color.canvas)
                }
            }
            .navigationDestination(for: TabsRoute.self) { route in
                TabsDestination(route: route, navigator: navigator, content: content, hostViews: hostViews)
            }
        }
        .filesZoomScope()
    }
}

/// The iPad split's detail column (I1–I8): its panes (`PadPanes`, one until Split Right or Split Down), each a strip
/// (`PadStrip`: the space's tabs, "+", the modes) over its own stack, which holds the tab's mode (`TabScreen` in its
/// strip layout: no header, no capsule) and what it pushes (a file, a commit's diff, the space's details), so a pushed
/// screen opens under the strip, in the pane. Hairlines between the panes, which a drag moves. Before any tab is open,
/// where to find one.
struct PadSplitDetail: View {
    @Bindable var navigator: SpacesNavigator
    let content: TabsContent
    let hostViews: SpacesHostViews
    /// The sidebar is hidden: the leading top pane's strip leads with its pill and the space's capsule (I8).
    let sidebarHidden: Bool

    /// The column's width as the shell gives it, until the panes are measured.
    @Environment(\.tabsColumnWidth) private var column

    var body: some View {
        let panes = navigator.panes
        let layout = panes.layout(in: CGRect(origin: .zero, size: navigator.paneRoom))
        PadPanesLayout(panes: panes) {
            ForEach(panes.leaves.map(\.id), id: \.self) { id in
                let frame = layout.panes[id]
                PadPaneColumn(navigator: navigator, pane: id, content: content, hostViews: hostViews,
                              sidebarHidden: sidebarHidden && id == panes.leaves.first?.id, split: panes.isSplit,
                              layoutButton: frame.map { $0.minY < 1 && $0.maxX > navigator.paneRoom.width - 1
                                  && $0.width >= PadLayoutButton.room } ?? (id == panes.leaves.first?.id))
                    .environment(\.tabsColumnWidth, navigator.paneRoom.width > 0 ? layout.panes[id]?.width : column)
                    .layoutValue(key: PadPanesLayout.Item.self, value: .pane(id))
            }
            ForEach(Array(layout.dividers.indices), id: \.self) { index in
                PadPaneDivider(navigator: navigator, index: index)
                    .layoutValue(key: PadPanesLayout.Item.self, value: .divider(index))
            }
        }
        .coordinateSpace(.named(PadPaneDivider.space))
        .onGeometryChange(for: CGSize.self) { $0.size } action: { navigator.paneRoom = $0 }
        .background(Color.canvas)
        .background { PadColumnMarker().accessibilityHidden(true) }
    }
}

/// Places the detail column's panes and dividers where `PadPanes.layout` puts them: real layout frames (not offsets),
/// so each pane gets the safe area and the keyboard its own edges touch.
struct PadPanesLayout: Layout {
    enum Item: LayoutValueKey, Equatable {
        case pane(PadPanes.ID), divider(Int)
        static let defaultValue = Item.divider(-1)
    }

    let panes: PadPanes

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let layout = panes.layout(in: CGRect(origin: .zero, size: bounds.size))
        for subview in subviews {
            let frame: CGRect
            switch subview[Item.self] {
            case .pane(let id): frame = layout.panes[id] ?? .zero
            case .divider(let index):
                guard layout.dividers.indices.contains(index) else { frame = .zero; break }
                // The hairline in the middle of a band a finger or the pointer can take.
                let line = layout.dividers[index].frame
                frame = layout.dividers[index].axis == .columns
                    ? line.insetBy(dx: -PadPaneDivider.reach, dy: 0)
                    : line.insetBy(dx: 0, dy: -PadPaneDivider.reach)
            }
            subview.place(at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                          proposal: ProposedViewSize(frame.size))
        }
    }
}

/// One pane of the detail column: its tab's strip over its stack. The focused pane's tab and stack are the
/// navigator's path; another pane's are kept in `PadPanes` and a touch anywhere in it focuses it (its strip dims while
/// it is not, as an inactive window's toolbar does).
struct PadPaneColumn: View {
    @Bindable var navigator: SpacesNavigator
    let pane: PadPanes.ID
    let content: TabsContent
    let hostViews: SpacesHostViews
    let sidebarHidden: Bool
    /// The column is split: the focus shows.
    let split: Bool
    /// Its strip has the layout button (the top right pane's).
    let layoutButton: Bool

    @Environment(\.tabsRootTitle) private var rootTitle
    private var agents: Bool { rootTitle == MobileSection.agents.title }
    private var focused: Bool { navigator.panes.focused == pane }

    var body: some View {
        let ref = navigator.paneTab(pane)
        let tab = ref.flatMap { navigator.model.tab($0) == nil ? nil : $0 }
        // Above the stack, not a bar of it: a `safeAreaBar` on the stack never reached its hosted root (the root's own
        // bar, the mode's row, drew under the strip).
        VStack(spacing: 0) {
            if let tab {
                PadStrip(navigator: navigator, ref: tab, content: content, sidebarHidden: sidebarHidden, pane: pane,
                         layoutButton: layoutButton)
                    .opacity(split && !focused ? 0.55 : 1)
            }
            stack(ref)
        }
        .background(Color.canvas)
        .environment(\.padPaneFocused, focused)
        // Beside whatever the touch does in the pane (a terminal taking the keys, a pill, a row).
        .simultaneousGesture(TapGesture().onEnded { navigator.focusPane(pane) })
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pad-pane-\(navigator.panes.leaves.firstIndex { $0.id == pane } ?? 0)")
        .accessibilityAddTraits(split && focused ? .isSelected : [])
    }

    private func stack(_ ref: TabRef?) -> some View {
        let id = pane, navigator = navigator
        return NavigationStack(path: Binding(get: { navigator.paneDetail(id) }, set: { navigator.setPaneDetail(id, $0) })) {
            Group {
                if let ref {
                    TabScreen(model: navigator.model, ref: ref,
                              path: Binding(get: { navigator.panePath(id) }, set: { navigator.setPanePath(id, $0) }),
                              content: content)
                        .environment(\.tabsSplitDetail, true)
                        .environment(\.tabsPadStrip, true)
                        .id(ref)
                } else {
                    // As the sidebar's section says it: a space's tabs, or a conversation.
                    ContentUnavailableView {
                        Label(agents ? "No conversation open" : "No tab open",
                              systemImage: agents ? "bubble.left.and.bubble.right" : "square.on.square")
                    } description: {
                        Text(agents ? "Open a conversation in the sidebar." : "Open a space in the sidebar.")
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color.canvas)
                }
            }
            .navigationDestination(for: TabsRoute.self) { route in
                TabsDestination(route: route, navigator: navigator, content: content, hostViews: hostViews)
            }
        }
        .filesZoomScope()
    }
}

/// The hairline between two panes, in a band that a drag moves (only the panes either side change; each keeps
/// `PadPanes.dragMinimum`).
struct PadPaneDivider: View {
    let navigator: SpacesNavigator
    let index: Int

    /// How far either side of the hairline a drag can start.
    static let reach: CGFloat = 8
    static let space = "pad-panes"

    var body: some View {
        let divider = navigator.panes.layout(in: CGRect(origin: .zero, size: navigator.paneRoom)).dividers
        let current = divider.indices.contains(index) ? divider[index] : nil
        let columns = current?.axis != .rows
        ZStack {
            Rectangle()
                .fill(Color.hairline)
                .frame(width: columns ? PadPanes.divider : nil, height: columns ? nil : PadPanes.divider)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .contentShape(Rectangle())
        .hoverEffect(.highlight)
        .gesture(
            DragGesture(minimumDistance: 1, coordinateSpace: .named(Self.space))
                .onChanged { value in
                    guard let current else { return }
                    let shares = PadPanes.dragged(current, to: columns ? value.location.x : value.location.y)
                    if shares != current.shares { navigator.panes.setShares(shares, at: current.path) }
                }
        )
        .accessibilityHidden(true)
    }
}

extension EnvironmentValues {
    /// The pane is the focused one of the iPad's detail column (`PadPanes`): its terminal takes a hardware keyboard's
    /// keys as it shows or as the pane takes the focus, another pane's never does. True everywhere else.
    @Entry var padPaneFocused = true
}

/// The iPad tab's column as a view UIKit lays out (behind the strip and the column's stack, which has no visible bar
/// of its own): `MobileSplitTests` measure the column by it.
struct PadColumnMarker: UIViewRepresentable {
    final class Marker: UIView {}

    func makeUIView(context: Context) -> Marker {
        let marker = Marker()
        marker.isUserInteractionEnabled = false
        marker.isAccessibilityElement = false
        return marker
    }

    func updateUIView(_ marker: Marker, context: Context) {}
}
