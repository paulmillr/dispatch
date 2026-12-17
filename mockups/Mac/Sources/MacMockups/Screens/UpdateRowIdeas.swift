import SwiftUI

// General's Dispatch card as it shipped (`SettingsUpdateHeader`): the version is the card's title, where the update
// stands and its one action at the line's end, Automatic updates an ordinary row below. The page at rest, then the
// card while an update downloads and once it is ready. Drawn with Settings' metrics (SettingsGroup, SettingsRow,
// SettingsSwitchStyle, the fold buttons) and palette; picked over a split button, a version pill, a sentence with
// links and a Manual | Automatic control.

enum UpdateRowIdeas {
    static let screens: [Screen] = [
        Screen("U6e-card-title", group: "updates", "The version is the card's title; Automatic updates an ordinary row") {
            Board()
        },
    ]

    enum Phase: Equatable { case rest, downloading(Double), ready }

    static let installed = "0.1.11", newer = "0.2.0"

    // MARK: Board: the page at rest, then the card's other states

    struct Board: View {

        var body: some View {
            HStack(alignment: .top, spacing: 28) {
                SettingsPage { DispatchCard(phase: .rest) }
                VStack(alignment: .leading, spacing: 10) {
                    caption("Downloading")
                    DispatchCard(phase: .downloading(0.62)).frame(width: 516)
                    caption("Ready").padding(.top, 14)
                    DispatchCard(phase: .ready).frame(width: 516)
                }
                .padding(.top, 150)
            }
        }

        private func caption(_ text: String) -> some View {
            Text(text.uppercased()).font(.system(size: 10.5, weight: .semibold)).tracking(1).foregroundStyle(Chrome.muted)
        }
    }

    /// Settings' window: the title, the pages, General's Terminal card folded, then the Dispatch card.
    struct SettingsPage<Card: View>: View {
        @ViewBuilder let card: Card

        var body: some View {
            VStack(spacing: 0) {
                Text("Settings").font(.system(size: 13, weight: .semibold)).foregroundStyle(Chrome.muted)
                    .frame(maxWidth: .infinity).frame(height: 38)
                    .overlay(alignment: .trailing) {
                        Text("Search").font(.system(size: 12)).foregroundStyle(Chrome.muted.opacity(0.7))
                            .padding(.horizontal, 7).frame(width: 130, height: 22, alignment: .leading)
                            .background(Chrome.palette.control, in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Chrome.palette.controlBorder))
                            .padding(.trailing, 12)
                    }
                    .background(Chrome.sidebar)
                    .overlay(alignment: .bottom) { Rectangle().fill(Chrome.palette.separator).frame(height: 1) }
                HStack(spacing: 2) {
                    ForEach(["General", "Theme", "Features", "Keyboard", "Hosts"], id: \.self) { tab in
                        Text(tab).font(.system(size: 12.5))
                            .foregroundStyle(tab == "General" ? Chrome.ink : Chrome.muted)
                            .padding(.horizontal, 14).padding(.vertical, 5)
                            .background(tab == "General" ? Chrome.palette.control : .clear, in: RoundedRectangle(cornerRadius: 5))
                    }
                }.padding(.top, 12).padding(.bottom, 14)
                VStack(spacing: 8) {
                    Group_(title: "Terminal") {
                        Row(title: "Tabs & spaces", detail: "reopens spaces · ~ · login shell · scrollback") { FoldButton() }
                        Row(title: "Security", detail: "no clipboard writes · unsafe pastes ask · secure at password prompts · no images",
                            hand: true) { FoldButton() }
                    }
                    card
                }.padding(.horizontal, 22)
                HStack {
                    Spacer()
                    Text("Restore All Defaults…").font(.system(size: 12)).foregroundStyle(Chrome.palette.detail)
                }.padding(.horizontal, 22).padding(.vertical, 14)
            }
            .frame(width: 560)
            .background(Chrome.window)
            .foregroundStyle(Chrome.ink)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Chrome.border))
        }
    }

    // MARK: The card, per idea

    struct DispatchCard: View {
        let phase: Phase

        var body: some View {
            Group_(header: { TitleHeader(phase: phase) }) {
                Row(title: "Automatic updates", detail: "checks daily, asks before restarting", hand: true) { Switch(on: true) }
                Row(title: "Import & export", detail: "from Terminal, iTerm2, Ghostty or another Mac · export to a folder") { FoldButton() }
                Row(title: "Experiments & troubleshooting", detail: "slow connection mode, model sliders, diagnostics, reset") { FoldButton() }
            }
        }
    }

    /// The card's title: the version, then where the update stands and its action.
    struct TitleHeader: View {
        let phase: Phase

        var body: some View {
            HStack(spacing: 8) {
                (phase == .rest ? Text("Dispatch \(installed)") : versionArrow).fontWeight(.semibold)
                Spacer(minLength: 8)
                switch phase {
                case .rest:
                    Text("up to date").font(.system(size: 12)).foregroundStyle(Chrome.palette.detail)
                    Image(systemName: "arrow.clockwise").font(.system(size: 11, weight: .semibold)).foregroundStyle(Chrome.palette.detail)
                case .downloading(let fraction):
                    Text("\(Int(fraction * 100))% · 25 of 40 MB").font(.system(size: 12)).monospacedDigit().foregroundStyle(Chrome.palette.detail)
                    Image(systemName: "xmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Chrome.palette.detail)
                case .ready:
                    AccentCapsule(title: "Restart and Install")
                }
            }
            .font(.system(size: 13.5))
            .padding(.top, 10).padding(.bottom, 7)
            .frame(minHeight: 22)
            .overlay(alignment: .bottom) {
                if case .downloading(let fraction) = phase { ProgressEdge(fraction: fraction).offset(y: 1) }
            }
        }
    }

    // MARK: Settings' pieces

    /// "Dispatch 0.1.11 → 0.2.0", the new version in the accent.
    @MainActor static var versionArrow: Text {
        Text("Dispatch \(installed) ") + Text(Image(systemName: "arrow.right")).foregroundColor(Chrome.accent).font(.system(size: 10, weight: .bold))
            + Text(" \(newer)").foregroundColor(Chrome.accent)
    }

    /// SettingsGroup: a title or header, then rows split by hairlines.
    struct Group_<Header: View, Content: View>: View {
        @ViewBuilder let header: Header
        @ViewBuilder let content: Content

        var body: some View {
            VStack(alignment: .leading, spacing: 0) {
                header.zIndex(1)
                VStack(spacing: 0) { content }.padding(.bottom, 4)
            }
            .padding(.horizontal, 14)
            .background(Chrome.sidebar, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Chrome.border))
        }
    }

    struct Row<Control: View>: View {
        let title: String
        let detail: String
        var hand = false
        @ViewBuilder let control: Control

        var body: some View {
            VStack(spacing: 0) {
                Rectangle().fill(Chrome.palette.separator).frame(height: 1)
                HStack(spacing: 16) {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 5) {
                            Text(title).font(.system(size: 13.5))
                            if hand { Hand() }
                        }
                        Text(detail).font(.system(size: 12)).foregroundStyle(Chrome.palette.detail)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 8)
                    control
                }.padding(.vertical, 9)
            }
        }
    }

    struct Hand: View {
        var body: some View {
            Image(systemName: "hand.raised.fill").imageScale(.small).font(.system(size: 11)).foregroundStyle(Chrome.palette.detail)
        }
    }

    struct FoldButton: View {
        var body: some View {
            Image(systemName: "slider.horizontal.3").font(.system(size: 11, weight: .medium))
                .foregroundStyle(Chrome.palette.detail)
                .padding(.horizontal, 8).frame(height: 24)
                .background(Chrome.palette.control, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Chrome.palette.controlBorder, lineWidth: 0.5))
        }
    }

    struct AccentCapsule: View {
        let title: String

        var body: some View {
            Text(title).font(.system(size: 12.5, weight: .semibold)).foregroundStyle(Chrome.window)
                .padding(.horizontal, 11).frame(height: 24)
                .background(Chrome.accent, in: Capsule())
        }
    }

    /// SettingsSwitchStyle.
    struct Switch: View {
        let on: Bool

        var body: some View {
            Capsule().fill(on ? Chrome.accent : Chrome.palette.controlBorder)
                .overlay(alignment: on ? .trailing : .leading) {
                    Circle().fill(on ? .white : Chrome.muted).frame(width: 16, height: 16).padding(2)
                }
                .frame(width: 34, height: 20)
        }
    }

    /// The sheet's footer edge as the card's hairline: the download's fraction in the accent, a glint at its end.
    struct ProgressEdge: View {
        let fraction: Double

        var body: some View {
            GeometryReader { geometry in
                ZStack(alignment: .leading) {
                    Rectangle().fill(Chrome.palette.separator)
                    Rectangle().fill(Chrome.accent).frame(width: geometry.size.width * fraction)
                        .overlay(alignment: .trailing) {
                            Rectangle().fill(LinearGradient(colors: [Chrome.accent.opacity(0), .white.opacity(0.7)],
                                                            startPoint: .leading, endPoint: .trailing)).frame(width: 40)
                        }
                }
            }.frame(height: 2)
        }
    }
}

extension UpdateRowIdeas.Group_ where Header == UpdateRowIdeas.GroupTitle {
    init(title: String, @ViewBuilder content: () -> Content) {
        self.init(header: { UpdateRowIdeas.GroupTitle(title: title) }, content: content)
    }
}

extension UpdateRowIdeas {
    struct GroupTitle: View {
        let title: String

        var body: some View {
            Text(title).font(.system(size: 13.5, weight: .semibold))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 10).padding(.bottom, 7)
        }
    }
}
