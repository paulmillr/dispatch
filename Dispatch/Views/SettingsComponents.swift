import SwiftUI

/// A Settings card: the box every page's rows sit in, under its title or a header of its own (General's Dispatch card
/// heads with the version and its updates).
struct SettingsGroup<Header: View, Content: View>: View {
    @ViewBuilder let header: Header
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Above the rows: a header's progress edge lies over the first row's separator.
            header.zIndex(1)
            VStack(spacing: 0) { content }
                .padding(.bottom, 4)
        }.padding(.horizontal, 14)
            .background(Chrome.sidebar, in: RoundedRectangle(cornerRadius: 8))
            .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(Chrome.border) }
    }
}

extension SettingsGroup where Header == SettingsGroupTitle {
    init(title: String, @ViewBuilder content: () -> Content) {
        self.init(header: { SettingsGroupTitle(title: title) }, content: content)
    }
}

/// A card's title above its rows.
struct SettingsGroupTitle: View {
    let title: String

    var body: some View {
        Text(title).fontWeight(.semibold).foregroundStyle(SettingsControlStyle.selectedText)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 10).padding(.bottom, 7)
    }
}

/// A folded option, in the well under its row: the title with its detail beside it, or below it (wrapping) for a
/// longer one, the control at the trailing edge.
struct SettingsOption<Control: View>: View {
    @Environment(\.appTypography) private var typography
    let title: String
    var detail: String?
    var detailBelow = false
    var privacy: String?
    var info: String?
    @ViewBuilder let control: Control

    var body: some View {
        HStack(spacing: 12) {
            if detailBelow {
                VStack(alignment: .leading, spacing: 2) {
                    SettingsTitle(title: title, privacy: privacy, info: info).font(typography, .label)
                    if let detail {
                        Text(detail).font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            } else {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    SettingsTitle(title: title, privacy: privacy, info: info).font(typography, .label)
                    if let detail { Text(detail).font(typography, .body).foregroundStyle(SettingsControlStyle.detail).lineLimit(1) }
                }
            }
            Spacer(minLength: 0)
            control
        }.padding(.vertical, 7)
    }
}

/// One Settings line: a separator above, the title and its muted detail, the control at the trailing edge.
struct SettingsRow<Control: View>: View {
    @Environment(\.appTypography) private var typography
    let title: String
    var detail: String?
    var indented = false
    /// How the setting works, when the detail line cannot say it: shown on hovering an info mark beside the title.
    var info: String?
    @ViewBuilder let control: Control

    var body: some View {
        VStack(spacing: 0) {
            SettingsSeparator()
            HStack(spacing: 16) {
                VStack(alignment: .leading, spacing: 2) {
                    SettingsTitle(title: title, info: info)
                    // Wraps rather than truncates beside a wide control.
                    if let detail {
                        Text(detail).font(typography, .body).foregroundStyle(SettingsControlStyle.detail)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }.padding(.leading, indented ? 18 : 0)
                Spacer(minLength: 8)
                control
            }.padding(.vertical, 9)
        }
    }
}

/// A setting's title. A raised hand after it is only for a setting that exposes or saves something private one might
/// not expect; hovering it says what. A safe setting says so in its detail, and how one works goes in `info`: a hand on
/// every setting hides the few that matter.
struct SettingsTitle: View {
    let title: String
    var privacy: String?
    /// An explanation (not a privacy note): an info mark whose tooltip holds it.
    var info: String?

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 5) {
            Text(title)
            if let info {
                Image(systemName: "info.circle").imageScale(.small).foregroundStyle(SettingsControlStyle.detail)
                    .contentShape(Rectangle()).help(info)
                    .accessibilityLabel("About").accessibilityHint(info)
            }
            if let privacy {
                Image(systemName: "hand.raised.fill").imageScale(.small).foregroundStyle(SettingsControlStyle.detail)
                    // Named in the tooltip: the hand alone doesn't say what it's about.
                    .contentShape(Rectangle()).help("Privacy: " + privacy)
                    .accessibilityLabel("Privacy").accessibilityHint(privacy)
            }
        }
    }
}

struct SettingsSeparator: View {
    var body: some View { Rectangle().fill(Chrome.palette.separator).frame(height: 1) }
}
