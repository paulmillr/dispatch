import SwiftUI

/// What stays of a tab's reading when a file's code moves between the pane beside the log and the sheet over it, and from
/// one file to the next: Diff or Source, and how far each file was read.
@MainActor @Observable final class CommitReading {
    /// The whole file, where it can be shown.
    var source = false
    /// The files that have no source to show: deleted, binary, or changed again since.
    var sourceless: Set<FilesRoute> = []
    /// What the sheet's header says of each file, as its page reads it.
    var headers: [FilesRoute: CommitFileHeader] = [:]
    /// The first row in sight, by file.
    @ObservationIgnored var tops: [FilesRoute: Int] = [:]
}

/// A file's name, where it is and how it changed, and what its menu copies.
struct CommitFileHeader: Equatable {
    var title: String
    var subtitle: String
    var path: String
    var diff: String?

    init(path: String, subtitle: String = "", diff: String? = nil) {
        title = (path as NSString).lastPathComponent
        self.subtitle = subtitle
        self.path = path
        self.diff = diff
    }
}

/// A file's place in the reading, for its code's list.
struct CommitPlace {
    let reading: CommitReading
    let route: FilesRoute
}

extension EnvironmentValues {
    /// Where the code list starts, and keeps how far it was read.
    @Entry var commitPlace: CommitPlace? = nil
    /// The file is a page of the sheet, which has the header and the Diff / Source switch for all of them.
    @Entry var commitFileInSheet = false
}

/// Commits' log and, where both have room (`beside`), the code of the file opened in it (`MobileTabs.paneRoutes`). Else that
/// is in a sheet over the tab (`CommitFileSheet`): turned, or with the sidebar hidden, it goes from one to the other.
struct CommitsHost<List: View>: View {
    let model: MobileTabs
    let ref: TabRef
    let files: FilesModeContent
    let beside: Bool
    /// The list's width with a file beside it; nil: the iPad's.
    var listWidth: CGFloat? = nil
    @ViewBuilder var list: List
    @Environment(\.accessibilityReduceMotion) private var still

    /// The least width for both: the list's 360 points, and code lines that seldom wrap.
    static var besideWidth: CGFloat { 800 }

    var body: some View {
        let chosen = model.paneRoutes[ref]?[.commits]
        let stale = chosen.map { !files.paneShows(ref, $0) } ?? false
        let route = stale ? nil : chosen
        PadListPane(listWidth: listWidth, shows: route != nil && beside) {
            list.environment(\.filesPaneSelection, route)
        } pane: {
            if let route { CommitCode(model: model, ref: ref, files: files, route: route) }
        }
        .animation(still ? nil : .smooth(duration: 0.28), value: route != nil && beside)
        .onChange(of: stale, initial: true) { _, stale in
            if stale { model.closeCommitFile(ref) }
        }
    }
}

/// An opened file's code, with its place in the reading.
private struct CommitCode: View {
    let model: MobileTabs
    let ref: TabRef
    let files: FilesModeContent
    let route: FilesRoute

    var body: some View {
        files.pane(ref, route)
            .id(route)
            .environment(\.commitPlace, CommitPlace(reading: model.reading(ref), route: route))
            .environment(\.closeFilesPane) { model.closeCommitFile(ref) }
    }
}

/// The code of the file opened in Commits over its tab: a drag closes it, a swipe moves to the next file. The tab presents it,
/// not the log: a phone turned on its side swaps the log's screen for another, and a sheet whose presenter goes never ends
/// its animation.
struct CommitFileSheet: ViewModifier {
    let model: MobileTabs
    let ref: TabRef
    let files: FilesModeContent
    /// The tab shows Commits, without room for the code beside its log.
    let applies: Bool
    /// `applies` as of the last layout: the sheet's own closure is from when it opened.
    @State private var now = Now()

    private final class Now { var applies = false }

    func body(content: Content) -> some View {
        now.applies = applies
        let route = applies ? model.paneRoutes[ref]?[.commits] : nil
        return content.sheet(isPresented: Binding(get: { route != nil }, set: { [now] shown in
            // Dragged down; one that goes because the code now fits beside the log stays open there.
            if !shown, now.applies { model.closeCommitFile(ref) }
        })) {
            if let route = model.paneRoutes[ref]?[.commits] {
                CommitFilePager(routes: files.siblings(ref, route), route: route, reading: model.reading(ref)) {
                    model.paneRoutes[ref, default: [:]][.commits] = $0
                } close: {
                    model.closeCommitFile(ref)
                } page: {
                    CommitCode(model: model, ref: ref, files: files, route: $0)
                }
                .presentationDetents([.large])
                .presentationDragIndicator(.visible)
                .presentationBackground(Color.canvas)
                .modifier(CommitSheetSize())
            }
        }
    }
}

/// On an iPad as large as a page, not the small form in its middle.
private struct CommitSheetSize: ViewModifier {
    @Environment(\.horizontalSizeClass) private var width

    func body(content: Content) -> some View {
        if width == .compact { content } else { content.presentationSizing(.page) }
    }
}

/// A commit's files side by side, one to a page; only those around the one shown are read.
struct CommitFilePager<Page: View>: View {
    let routes: [FilesRoute]
    let route: FilesRoute
    @Bindable var reading: CommitReading
    let show: (FilesRoute) -> Void
    let close: () -> Void
    @ViewBuilder let page: (FilesRoute) -> Page
    @State private var shown: FilesRoute?

    init(routes: [FilesRoute], route: FilesRoute, reading: CommitReading, show: @escaping (FilesRoute) -> Void, close: @escaping () -> Void,
         @ViewBuilder page: @escaping (FilesRoute) -> Page) {
        // One the commit no longer lists (an uncommitted file since committed) still shows, alone.
        self.routes = routes.contains(route) ? routes : [route]
        self.route = route
        self.reading = reading
        self.show = show
        self.close = close
        self.page = page
        _shown = State(initialValue: route)
    }

    var body: some View {
        ScrollView(.horizontal) {
            LazyHStack(spacing: 0) {
                ForEach(routes, id: \.self) { route in
                    page(route)
                        .environment(\.commitFileInSheet, true)
                        .containerRelativeFrame([.horizontal, .vertical])
                        // VoiceOver reads the page shown, and moves on by an action.
                        .accessibilityHidden(route != (shown ?? self.route))
                        .accessibilityAction(named: "Next file") { step(1) }
                        .accessibilityAction(named: "Previous file") { step(-1) }
                }
            }
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.paging)
        .scrollIndicators(.hidden)
        .scrollPosition(id: $shown)
        // One header and one switch for all of them, which stay in their places under a swipe.
        .safeAreaBar(edge: .top, spacing: 0) {
            CommitFileBar(header: reading.headers[route] ?? CommitFileHeader(path: route.path ?? ""), place: place, close: close)
                // Under the sheet's grabber, on its own ground: the system's edge effect would be the sideways scroll view's.
                .padding(.top, 10)
                .background { Color.canvas.ignoresSafeArea() }
        }
        .safeAreaBar(edge: .bottom, spacing: 0) {
            CommitFileBottomBar(source: $reading.source, sourceDisabled: reading.sourceless.contains(route)).environment(\.commitFileInSheet, true)
        }
        .onChange(of: shown) { _, shown in
            if let shown, shown != route { show(shown) }
        }
        .accessibilityIdentifier("commit-file-pager")
    }

    private var place: String? { routes.count > 1 ? routes.firstIndex(of: route).map { "\($0 + 1) of \(routes.count)" } : nil }

    private func step(_ delta: Int) {
        guard let at = routes.firstIndex(of: shown ?? route), routes.indices.contains(at + delta) else { return }
        withAnimation { shown = routes[at + delta] }
    }
}
