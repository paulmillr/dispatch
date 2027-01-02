import DispatchCore
import SwiftUI

/// The Files segment's modes, the mode button's Files section (H1, H3): Files and Commits (whose first row, the
/// uncommitted changes, opens like a commit). Glyphs as the Mac's.
enum FilesMode: String, CaseIterable, Identifiable, Hashable, Sendable {
    case files, commits
    var id: Self { self }

    /// A mode as an earlier build saved it: its Review (gone) comes back as Commits, where the uncommitted changes are.
    init?(saved: String) {
        if saved == "review" { self = .commits } else { self.init(rawValue: saved) }
    }

    /// The Mac's files tab this mode is, whose `FilesTab.tabName` names a tab showing it.
    var tab: FilesTab {
        switch self {
        case .files: .files
        case .commits: .commits
        }
    }

    var title: String {
        switch self {
        case .files: "Files"
        case .commits: "Commits"
        }
    }

    var symbol: String {
        switch self {
        case .files: "folder"
        case .commits: "scroll"
        }
    }

    /// The modes a tab offers: both inside a git repository, Files alone outside one.
    static func available(repository: Bool) -> [FilesMode] { repository ? allCases : [.files] }
}

/// A screen a Files mode pushes over the tab (a file's preview, a commit, the uncommitted changes, a file's diff), on
/// the app's one stack (`TabsRoute.files`): it covers the whole tab, its header and the capsule, as every push does.
/// Each mode names its screens by what they show; the mode's `FilesModeContent.destination` builds them.
struct FilesRoute: Hashable, Sendable {
    let mode: FilesMode
    /// A path on the host (a file to preview, a change to diff): absolute, or relative to the repository's root.
    var path: String? = nil
    /// A commit (its full or abbreviated name), or another revision the screen compares against.
    var revision: String? = nil
    /// Anything else the screen needs to tell two pushes apart (a rename's old path, an uncommitted change's area).
    var detail: String? = nil
}

/// Whether a tab's host can serve Files, from the host as Spaces sees it (`TabsHost`): a plain SSH login has no helper
/// (S1), a helper without the Files & git grant may not read (S2), a link that is down shows the last listing dimmed
/// with Reconnect (S3). The phone's version of the Mac's `FilesAvailability` (`Dispatch/Files/FilesModels.swift`).
enum MobileFilesAvailability: Equatable {
    case available
    /// The tab connected as plain SSH: no helper on that host.
    case plainSSH(host: String)
    /// The helper runs, but the host's Files & git switch is off.
    case notGranted(host: String)
    /// The host's link is down or reconnecting after a drop; `since` is when it went (nil: never connected).
    case offline(host: String, since: Date?)

    init(_ host: TabsHost) {
        if host.plain {
            self = .plainSSH(host: host.name)
        } else if !host.files {
            self = .notGranted(host: host.name)
        } else if host.state == .offline || host.reconnecting {
            // Down, or reconnecting after a drop; a connection being made (the foreground's) is not offline.
            self = .offline(host: host.name, since: host.offlineSince)
        } else {
            self = .available
        }
    }

    /// The modes can show (offline: the last listing, dimmed); S1 and S2 replace them with their explanation.
    var showsModes: Bool {
        switch self {
        case .available, .offline: true
        case .plainSSH, .notGranted: false
        }
    }

    var isOffline: Bool { if case .offline = self { true } else { false } }

    /// The host's helper answers Files now: available and connected (not only on its way). Files' listings read again
    /// when this turns true (`FilesBrowser.reconnected`).
    static func online(_ host: TabsHost) -> Bool { Self(host) == .available && host.state == .connected }
}

/// What a Files mode sees of its tab.
struct FilesModeContext {
    let tab: MobileTab
    let host: TabsHost
    let mode: FilesMode
    /// The folder the tab is in (its active pane's).
    let directory: String?
    /// The tab's repository and branch (`SpaceGitFacts`), nil until read.
    let git: SpaceGitFacts.Facts?
    let availability: MobileFilesAvailability
    /// Pushes a screen over the tab.
    let push: (FilesRoute) -> Void
}

/// One mode's part of the Files segment: its body, the row under the capsule (a breadcrumb or the branch, and round
/// `MobileBarButton`s), the tab bar's accessory and the screens it pushes (`FilesRoute` with its `mode`). The defaults
/// are placeholders.
struct FilesModeSlot {
    var body: @MainActor (FilesModeContext) -> AnyView = { AnyView(FilesModePlaceholder(mode: $0.mode)) }
    /// The row under the capsule; nil: none.
    var bar: @MainActor (FilesModeContext) -> AnyView? = { _ in nil }
    /// The modes' tab bar accessory; nil: none. While the host is offline the offline accessory takes the slot
    /// (`FilesOfflineAccessory`).
    var accessory: @MainActor (FilesModeContext) -> AnyView? = { _ in nil }
    var destination: @MainActor (TabRef, FilesRoute) -> AnyView = { _, route in AnyView(FilesModePlaceholder(mode: route.mode)) }
    /// The code of a file opened in the mode's list (`CommitsHost`: a commit's file, an uncommitted one), for a route that
    /// opens there; nil: `destination`'s screen.
    var pane: (@MainActor (TabRef, FilesRoute) -> AnyView)? = nil
    /// The files listed with the route's, in their order, which a swipe goes through.
    var siblings: @MainActor (TabRef, FilesRoute) -> [FilesRoute] = { _, route in [route] }
    /// Whether the pane's route still shows something; false empties the pane and forgets the route.
    var paneShows: @MainActor (TabRef, FilesRoute) -> Bool = { _, _ in true }
}

/// The seam the Files and Commits areas fill, one slot each, so no two areas write the same lines: each installs its
/// slot from its own file (`MobileComposition+FilesMode.swift`, `+CommitsMode.swift`), as the composition wires
/// Terminal and Chat. The host actions are the foundation's (S1's Install helper…, S3's Reconnect).
struct FilesModeContent {
    var files = FilesModeSlot()
    var commits = FilesModeSlot()
    /// S1's Install helper…: turns the host's Helper switch on (a reconnect).
    var installHelper: @MainActor (UUID) -> Void = { _ in }
    /// S3's Reconnect.
    var reconnect: @MainActor (UUID) -> Void = { _ in }

    func slot(_ mode: FilesMode) -> FilesModeSlot {
        switch mode {
        case .files: files
        case .commits: commits
        }
    }

    @MainActor func body(_ context: FilesModeContext) -> AnyView { slot(context.mode).body(context) }
    @MainActor func bar(_ context: FilesModeContext) -> AnyView? { slot(context.mode).bar(context) }
    @MainActor func accessory(_ context: FilesModeContext) -> AnyView? { slot(context.mode).accessory(context) }
    @MainActor func destination(_ tab: TabRef, _ route: FilesRoute) -> AnyView { slot(route.mode).destination(tab, route) }
    @MainActor func paneShows(_ tab: TabRef, _ route: FilesRoute) -> Bool { slot(route.mode).paneShows(tab, route) }
    @MainActor func siblings(_ tab: TabRef, _ route: FilesRoute) -> [FilesRoute] { slot(route.mode).siblings(tab, route) }
    @MainActor func pane(_ tab: TabRef, _ route: FilesRoute) -> AnyView {
        slot(route.mode).pane?(tab, route) ?? destination(tab, route)
    }
    /// The iPad's line under the context row, where the phone has the accessory (`PadBanner`).
    @MainActor func banner(_ context: FilesModeContext) -> AnyView? { accessory(context) }
}

/// A mode its area has not filled yet.
struct FilesModePlaceholder: View {
    let mode: FilesMode

    var body: some View {
        ContentUnavailableView {
            Label(mode.title, systemImage: mode.symbol)
        } description: {
            Text("Coming soon.")
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// The Files segment (H1, H3; S1, S2, S3): the mode the tab's mode button chose (`TabModeButton`: Files, and Commits
/// inside a git repository), alone under the tab's bar, its accessory in a glass capsule at the bottom. S1 and S2 take the whole segment: the host has no modes to offer.
struct TabFilesSegment: View {
    let model: MobileTabs
    /// `CommitsHost`'s.
    let beside: Bool
    let context: FilesModeContext
    let content: FilesModeContent
    @Binding var mode: FilesMode
    /// The tab's git repository (`SpaceGitFacts`): the modes' bar shows only inside one.
    let repository: Bool
    let notNow: () -> Void
    /// S2's Change integration…: the host's settings.
    let changeIntegration: () -> Void

    var body: some View {
        if context.availability.showsModes {
            shownMode
        } else {
            FilesUnavailableView(availability: context.availability, notNow: notNow,
                                 installHelper: { content.installHelper(context.host.id) },
                                 changeIntegration: changeIntegration)
        }
    }

    /// The mode alone under the tab's bar, and its accessory (offline) in a glass capsule at the bottom.
    private var shownMode: some View {
        let shown = FilesMode.available(repository: repository).contains(mode) ? mode : .files
        return Group {
            if shown == .commits {
                CommitsHost(model: model, ref: context.tab.ref, files: content, beside: beside) { content.body(context.with(mode: shown)) }
            } else {
                content.body(context.with(mode: shown))
            }
        }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .opacity(context.availability.isOffline ? 0.45 : 1)
            .background(Color.canvas)
            .safeAreaBar(edge: .bottom) {
                if let accessory = accessoryView(shown) {
                    accessory
                        .frame(maxWidth: .infinity)
                        .frame(height: 48)
                        .glassEffect(.regular.interactive(), in: Capsule())
                        .padding(.horizontal, 16)
                        .padding(.bottom, 4)
                }
            }
    }

    private func accessoryView(_ mode: FilesMode) -> AnyView? {
        if case .offline(let host, let since) = context.availability {
            return AnyView(FilesOfflineAccessory(host: host, since: since) { content.reconnect(context.host.id) })
        }
        return content.accessory(context.with(mode: mode))
    }
}

extension FilesModeContext {
    func with(mode: FilesMode) -> FilesModeContext {
        FilesModeContext(tab: tab, host: host, mode: mode, directory: directory, git: git, availability: availability, push: push)
    }
}

/// S3's accessory: "mba2 is offline · 2m ago" in amber, and Reconnect in the app tint. The modes' content dims under
/// it (`TabFilesSegment`); a mode that wants it elsewhere uses this view.
struct FilesOfflineAccessory: View {
    let host: String
    let since: Date?
    let reconnect: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "wifi.slash").accessibilityHidden(true)
            Text("\(host) is offline")
                .font(.body.weight(.semibold))
                .lineLimit(1)
            if let since {
                TimelineView(.periodic(from: since, by: 30)) { timeline in
                    Text(Self.ago(since, now: timeline.date))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 4)
            Button("Reconnect", action: reconnect)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Color.dispatchPink)
                .buttonStyle(.plain)
        }
        .foregroundStyle(Color.caution)
        .padding(.horizontal, 16)
        .accessibilityElement(children: .contain)
    }

    /// "2m ago", "just now", "3h ago", "2d ago".
    static func ago(_ date: Date, now: Date) -> String {
        FilesFormatting.ago(date, at: now, compact: true)
    }
}

/// S1 and S2: what Files needs on this host, Not now (back to the segment shown before) and the one thing that fixes it.
struct FilesUnavailableView: View {
    let availability: MobileFilesAvailability
    let notNow: () -> Void
    let installHelper: () -> Void
    let changeIntegration: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    struct Copy: Equatable {
        let symbol: String
        let title: String
        let message: String
        let action: String
    }

    static func copy(_ availability: MobileFilesAvailability) -> Copy? {
        switch availability {
        case .plainSSH(let host):
            Copy(symbol: "shippingbox", title: "Files needs the helper on \(host)",
                 message: "This login is plain SSH. Install the helper to browse files and read the log.",
                 action: "Install helper…")
        case .notGranted(let host):
            Copy(symbol: "lock.shield", title: "Files is not allowed on \(host)",
                 message: "The helper runs here, but its integration does not grant reading files or git. Change it to allow Files.",
                 action: "Change integration…")
        case .available, .offline:
            nil
        }
    }

    var body: some View {
        if let copy = Self.copy(availability) {
            GeometryReader { geometry in
                ScrollView {
                    VStack(spacing: 14) {
                        Image(systemName: copy.symbol)
                            .font(.system(size: 44, weight: .light))
                            .foregroundStyle(.secondary)
                            .accessibilityHidden(true)
                        Text(copy.title)
                            .font(.title3.weight(.semibold))
                            .multilineTextAlignment(.center)
                            .accessibilityAddTraits(.isHeader)
                        Text(copy.message)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .padding(.horizontal, typeSize.isAccessibilitySize ? 4 : 24)
                        actions(copy)
                            .padding(.top, 8)
                    }
                    .padding(.horizontal, 16)
                    // The mockup's: a third of the way down (one spacer above, two below).
                    .padding(.bottom, geometry.size.height * 0.24)
                    .frame(maxWidth: .infinity, minHeight: geometry.size.height)
                }
                .scrollBounceBehavior(.basedOnSize)
            }
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("files-unavailable")
        }
    }

    @ViewBuilder private func actions(_ copy: Copy) -> some View {
        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 10)) : AnyLayout(HStackLayout(spacing: 10))
        layout {
            Button(action: notNow) {
                Text("Not now")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.primary)
                    .padding(.horizontal, 18)
                    .frame(minHeight: 44)
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .glassEffect(.regular.interactive(), in: Capsule())
            .accessibilityHint("Shows the tab’s previous view")
            Button(action: { if case .plainSSH = availability { installHelper() } else { changeIntegration() } }) {
                Text(copy.action)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(Color.onAccent)
                    .padding(.horizontal, 18)
                    .frame(minHeight: 44)
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .glassEffect(.regular.tint(.dispatchPink).interactive(), in: Capsule())
            .accessibilityHint(availability == .plainSSH(host: hostName) ? "Turns the helper on for \(hostName) and reconnects"
                                                                           : "Opens \(hostName)’s settings")
        }
    }

    private var hostName: String {
        switch availability {
        case .plainSSH(let host), .notGranted(let host), .offline(let host, _): host
        case .available: ""
        }
    }
}
