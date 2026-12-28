import SwiftUI

// The iPad's own pieces: the columns' measures, the stats popover, and what the detail column shows under its strip
// (PadStrip.swift).

enum PadMetrics {
    static let sidebar: CGFloat = 320
    /// Commits' log beside a commit.
    static let list: CGFloat = 360
    /// A thread's and its composer's width in a wide column.
    static let measure: CGFloat = 672
}

/// Split View at half width: the stack, as on the phone, beside another app (dimmed).
struct PadHalfWidth<Content: View>: View {
    var width: CGFloat = 507
    @ViewBuilder var content: Content
    var body: some View {
        HStack(spacing: 0) {
            content
                .frame(width: width)
                .environment(\.horizontalSizeClass, .compact)
            Rectangle().fill(Color.black).frame(width: 10).ignoresSafeArea()
            Rectangle().fill(Color(uiColor: .systemGray5).opacity(0.35)).ignoresSafeArea()
                .overlay(Text("Another app").font(.title3).foregroundStyle(.tertiary))
        }
        .background(Color.black)
    }
}

/// A pane's own header, where a pushed screen had its bar.
struct PaneHeader<Subtitle: View, Trailing: View>: View {
    let title: String
    @ViewBuilder var subtitle: Subtitle
    @ViewBuilder var trailing: Trailing
    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.headline).lineLimit(1)
                subtitle.font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            .layoutPriority(1)
            Spacer(minLength: 12)
            trailing
        }
        .padding(.horizontal, 16).padding(.top, 2).padding(.bottom, 8)
    }
}

/// The pane before a row is picked.
struct PaneEmpty: View {
    let symbol: String
    let text: String
    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: symbol).font(.system(size: 36, weight: .light)).foregroundStyle(.tertiary)
            Text(text).font(.subheadline).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// The list + hairline + pane layout of Commits.
struct ListPane<List: View, Pane: View>: View {
    @ViewBuilder var list: List
    @ViewBuilder var pane: Pane
    var body: some View {
        HStack(spacing: 0) {
            list.frame(width: PadMetrics.list)
            Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5)
            pane.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}

/// I5: the host's stats as a popover from its glyph (`HostStatsPopoverContent`): the sheet's content without its bar.
struct HostPopover: View {
    var body: some View {
        ScrollView {
            VStack(spacing: 14) {
                HStack(spacing: 10) {
                    HostIdentity(line: "macOS 26.1 · 18 ms", live: true)
                    Spacer()
                    Image(systemName: "pencil").font(.subheadline.weight(.semibold)).foregroundStyle(Color.dispatchPink)
                        .frame(width: 34, height: 34).glassEffect(.regular.interactive(), in: Circle())
                }
                .padding(.top, 2)
                StatStripCard()
                Card(title: "Top processes", trailing: "by CPU") {
                    VStack(spacing: 12) {
                        ProcessRow(name: "node", value: "50%", fraction: 1)
                        ProcessRow(name: "cargo", value: "41%", fraction: 0.82)
                        ProcessRow(name: "rust-analyzer", value: "32%", fraction: 0.64)
                    }
                }
                ConnectionList()
                HostAction()
            }
            .padding(16)
        }
        .scrollDisabled(true)
        .frame(width: 360, height: 648)
    }
}

/// A popover's frame: the material panel with a leading arrow at `arrowY` from its top.
struct PopoverFrame<Content: View>: View {
    var arrowY: CGFloat
    @ViewBuilder var content: Content
    var body: some View {
        content
            .clipShape(RoundedRectangle(cornerRadius: 24))
            .background(Color.canvas, in: RoundedRectangle(cornerRadius: 24))
            .overlay(RoundedRectangle(cornerRadius: 24).stroke(Color.chipBorder, lineWidth: 0.5))
            .overlay(alignment: .topLeading) {
                Path { p in
                    p.move(to: CGPoint(x: 0, y: arrowY))
                    p.addLine(to: CGPoint(x: 14, y: arrowY - 14))
                    p.addLine(to: CGPoint(x: 14, y: arrowY + 14))
                    p.closeSubpath()
                }
                .fill(Color.canvas)
                .overlay {
                    Path { p in
                        p.move(to: CGPoint(x: 14, y: arrowY - 14))
                        p.addLine(to: CGPoint(x: 0, y: arrowY))
                        p.addLine(to: CGPoint(x: 14, y: arrowY + 14))
                    }
                    .stroke(Color.chipBorder, lineWidth: 0.5)
                }
                .offset(x: -13)
            }
            .shadow(color: .black.opacity(0.35), radius: 30, y: 12)
    }
}

// MARK: Bodies

struct PadCommitsBody: View {
    var empty = false
    let commit = MockGit.commits[0]
    var body: some View {
            ListPane {
                ScrollView { CommitGraphList(selected: empty ? nil : 1).padding(.top, 4) }
            } pane: {
                if empty {
                    PaneEmpty(symbol: "clock.arrow.circlepath", text: "Select a commit")
                } else {
                    VStack(spacing: 0) {
                        PaneHeader(title: commit.hash) {
                            Text("\(commit.age) ago · \(commit.author)")
                        } trailing: {
                            BarButton(symbol: "ellipsis")
                        }
                        CommitDetailBody(commit: commit)
                    }
                }
            }
    }
}

/// I4: the thread keeps its measure in the wide column, the composer with it. In a pane (`width`) both fill it.
struct PadChatBody: View {
    var width = PadMetrics.measure
    /// A split's other pane folds its empty composer away.
    var composer = true
    var body: some View {
        ThreadScroll {
            Bubble(text: "Add a theme toggle to the sidebar and make the unread rows stand out.", user: true)
            Bubble(text: "Added ThemeToggle in the sidebar footer and a useTheme hook that follows the system preference. Unread rows now carry an unread class on the item.", user: false)
            Bubble(text: "Put the class on the link, not the item.", user: true)
            Bubble(text: "Moving it. I'll also drop the `end` prop since it breaks nested routes.", user: false)
            ThoughtStack(thoughts: ["The row needs a class the link can read.", "Nested routes match by prefix, so `end` hides the parent's highlight.", "NavLink sets the active class itself; only the unread one is ours."],
                         elapsed: nil, width: min(width - 32, 430))
        }
        .environment(\.bubbleColumn, width - 32)
        .frame(maxWidth: width)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .scrollEdgeEffectStyle(.soft, for: .bottom)
        .safeAreaBar(edge: .bottom) {
            VStack(spacing: 0) {
                WorkingRow()
                if composer { Composer() }
            }
            .frame(maxWidth: width).frame(maxWidth: .infinity)
        }
        .background(Color.canvas)
    }
}
