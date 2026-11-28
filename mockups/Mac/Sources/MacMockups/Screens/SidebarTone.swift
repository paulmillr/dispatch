import SwiftUI

/// A proposal: Settings › Theme › Appearance › Match sidebar to terminal. On, the sidebar drops its glass (or the
/// palette's sidebar, flat) for the background the terminal and chat share (the scheme's, one per light or dark side),
/// flush, with a hairline in the scheme's colours before the content; the glass pieces on it (host discs, + space) pick
/// up that colour as glass does. Off is today's window. X3 goes further: the tab strip's bar follows as well.
enum SidebarTone {
    static let screens: [Screen] = [
        Screen("X1-compare", group: "sidebar-tone", "Match sidebar to terminal: off (today) and on, side by side") {
            HStack(alignment: .top, spacing: 36) {
                labelled("Off · today", window(follows: false))
                labelled("On · the sidebar in the terminal's background", window(follows: true))
            }
        },
        Screen("X2-chat", group: "sidebar-tone", "On, an agent's chat: the sidebar in the chat's background") {
            DispatchWindow(sidebar: Sample.sidebar) {
                Pane(strip: StripModel(tabs: [
                    TabItem(title: "Fix the invoice rounding", activity: .finished, shortcut: 1, selected: true),
                    TabItem(title: "tests", shortcut: 2),
                ], mode: .chat, agent: true)) {
                    ChatPane(items: Sample.chat, composer: ComposerModel(draft: "Also cover the zero-amount case"))
                }
            }
            .environment(\.sidebarFollowsTerminal, true)
        },
        Screen("X3-whole-window", group: "sidebar-tone", "Variant: the tab strip follows too, the whole window in the scheme's colour") {
            DispatchWindow(sidebar: Sample.sidebar) {
                Pane(strip: StripModel(tabs: [
                    TabItem(title: "app", shortcut: 1, selected: true),
                    TabItem(title: "tests", activity: .working, shortcut: 2),
                    TabItem(title: "~", shortcut: 3),
                ])) { TerminalScreen(lines: Sample.gitLog) }
            }
            .environment(\.sidebarFollowsTerminal, true)
            .environment(\.stripFollowsTerminal, true)
        },
        Screen("X4-settings", group: "sidebar-tone", "Settings › Theme › Appearance with the new switch") {
            AppearanceCard()
        },
    ]

    @MainActor private static func window(follows: Bool) -> some View {
        DispatchWindow(width: 860, height: 540, sidebar: SidebarModel(spaces: Array(Sample.sidebar.spaces.prefix(4)), width: 240)) {
            Pane(strip: StripModel(tabs: [
                TabItem(title: "app", shortcut: 1, selected: true),
                TabItem(title: "tests", activity: .working, shortcut: 2),
            ])) { TerminalScreen(lines: Sample.gitLog) }
        }
        .environment(\.sidebarFollowsTerminal, follows)
    }

    @MainActor private static func labelled(_ title: String, _ content: some View) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(title).font(Onboarding.sheetFont(15, bold: true)).foregroundStyle(Chrome.ink).padding(.leading, 4)
            content
        }
    }

    // MARK: Settings › Theme › Appearance

    /// The Appearance fold as SettingsView.appearanceOptions lists it, opened, with the new switch after Color-code
    /// remote hosts (it is about the window's colours, as that one; Liquid Glass follows, which it overrides for the
    /// sidebar).
    struct AppearanceCard: View {
        @State private var follows = true
        private var muted: Color { Onboarding.muted }
        private func font(_ size: CGFloat, bold: Bool = false) -> Font { Onboarding.sheetFont(size, bold: bold) }
        var body: some View {
            VStack(alignment: .leading, spacing: 6) {
                Text("Colors").font(font(12, bold: true)).foregroundStyle(muted).padding(.leading, 4)
                VStack(spacing: 0) {
                    row("Appearance", detail: "space size, opacity, contrast, host colors, sidebar, glass and animations") {
                        Image(systemName: "chevron.down").font(.system(size: 11, weight: .semibold)).foregroundStyle(muted)
                    }
                    rule
                    Group {
                        row("Space size") { slider("Regular", value: 0.5) }
                        row("Terminal opacity") { slider("100%", value: 1) }
                        row("Improve text contrast", detail: "brightens faint colors, keeps their hue") {
                            Picker("", selection: .constant(0)) { Text("Off").tag(0) }.labelsHidden().frame(width: 150)
                        }
                        row("Colorblind-friendly", detail: "lists and makes only colorblind-safe schemes") { toggle(.constant(false)) }
                        row("Color-code remote hosts", detail: "colored or gray icons, tabs and borders") { toggle(.constant(true)) }
                        row("Match sidebar to terminal", detail: "the sidebar takes the background of the terminal and chat beside it") {
                            toggle($follows)
                        }
                        .background(Chrome.accent.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
                        .overlay(alignment: .leading) { Callout(number: 1).offset(x: -30) }
                        row("Liquid Glass", detail: follows ? "the sidebar's glass gives way to the terminal's color" : nil) {
                            toggle(.constant(true))
                        }
                        row("Enable animations", detail: "off, as Reduce Motion in System Settings › Accessibility") { toggle(.constant(true)) }
                    }
                    .padding(.leading, 16)
                }
                .padding(.vertical, 4)
                .background(Chrome.sidebar.opacity(0.6), in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Chrome.border))
            }
            .frame(width: 560)
            .padding(.leading, 40).padding([.trailing, .vertical], 24)
            .background(Chrome.window, in: RoundedRectangle(cornerRadius: 14))
        }

        private var rule: some View { Rectangle().fill(Chrome.border).frame(height: 1).padding(.horizontal, 14) }
        private func toggle(_ isOn: Binding<Bool>) -> some View {
            Toggle("", isOn: isOn).toggleStyle(.switch).labelsHidden().controlSize(.small)
        }
        private func slider(_ value: String, value fraction: Double) -> some View {
            HStack(spacing: 12) {
                Slider(value: .constant(fraction)).controlSize(.small)
                Text(value).font(font(12)).foregroundStyle(Chrome.ink).frame(width: 56, alignment: .trailing)
            }
            .frame(width: 210)
        }
        private func row<Control: View>(_ title: String, detail: String? = nil, @ViewBuilder control: () -> Control) -> some View {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(font(13)).foregroundStyle(Chrome.ink)
                    if let detail { Text(detail).font(font(11.5)).foregroundStyle(muted) }
                }
                Spacer(minLength: 0)
                control()
            }
            .padding(.horizontal, 14).padding(.vertical, 9)
        }
    }
}
