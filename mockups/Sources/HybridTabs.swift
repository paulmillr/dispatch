import SwiftUI

enum FilesTabMode: Int, CaseIterable, Identifiable {
    case files, commits
    var id: Int { rawValue }
    var title: String { switch self { case .files: "Files"; case .commits: "Commits" } }
    var symbol: String { switch self { case .files: "folder"; case .commits: "scroll" } }
}

/// A tab in Files, as the app ships it (`TabFilesSegment`): the shipped header (Back, the title capsule, the mode button
/// lit on the mode's glyph: the folder, Commits' clock; Files' modes are in its menu), under it the mode's own row (its
/// place and its buttons); the mode's accessory (offline) a glass capsule at the bottom.
struct HybridShell<Content: View, Context: View, Trailing: View, Accessory: View>: View {
    let mode: FilesTabMode
    var hasAccessory = false
    @ViewBuilder var context: Context
    @ViewBuilder var trailing: Trailing
    @ViewBuilder var accessory: Accessory
    @ViewBuilder var content: Content

    var body: some View {
        NavigationStack {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.canvas)
                .safeAreaBar(edge: .top, spacing: 0) {
                    HStack(spacing: 10) { context; Spacer(minLength: 0); trailing }
                        .padding(.horizontal, 16).padding(.top, 4).padding(.bottom, 10)
                }
                .safeAreaBar(edge: .bottom) {
                    if hasAccessory {
                        accessory
                            .frame(height: 52)
                            .glassEffect(.regular.interactive(), in: Capsule())
                            .padding(.horizontal, 16).padding(.bottom, 4)
                    }
                }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    CapsuleTabHeader(title: "Sidebar theme toggle", state: ModeButtonState(shown: .files, agent: true, filesMode: mode))
                }
        }
    }
}

struct HybridFilesScreen: View {
    var body: some View {
        HybridShell(mode: .files) {
            HStack(spacing: 6) {
                Image(systemName: "folder").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                Breadcrumb(crumbs: ["app", "src"])
            }
        } trailing: {
            BarButton(symbol: "magnifyingglass"); BarButton(symbol: "arrow.up.arrow.down"); BarButton(symbol: "ellipsis")
        } accessory: { EmptyView() } content: {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(MockFiles.src.enumerated()), id: \.element.id) { index, file in
                        FileRow(file: file, last: index == MockFiles.src.count - 1)
                    }
                    Text("9 items").font(.footnote).foregroundStyle(.tertiary).padding(.top, 14)
                }
            }
        }
    }
}

/// H3 the log, C2 a commit unfolded in it, C2b what is not committed.
struct HybridCommitsScreen: View {
    var open: String? = nil
    var body: some View {
        HybridShell(mode: .commits) {
            HStack(spacing: 4) {
                Text(MockGit.branch).font(.subheadline.weight(.semibold))
                Text("· 148 commits").font(.subheadline).foregroundStyle(.secondary)
            }
            .lineLimit(1)
        } trailing: {
            BarButton(symbol: "magnifyingglass"); BarButton(symbol: "line.3.horizontal.decrease")
        } accessory: { EmptyView() } content: {
            ScrollView { CommitGraphList(open: open).padding(.top, 4) }
        }
    }
}

/// Terminal: the shipped header (the program in its subtitle, the mode button naming Files), the key bar at the bottom.
struct HybridTerminalScreen: View {
    var body: some View {
        NavigationStack {
            TerminalMock(lines: Array(TerminalMock.dev.prefix(8)) + [.prompt])
                .safeAreaBar(edge: .bottom) { KeyBar() }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { CapsuleTabHeader(title: "dev", subtitle: AnyView(TabSubtitle(shell: "pnpm")), state: ModeButtonState(shown: .terminal, agent: false)) }
        }
    }
}
