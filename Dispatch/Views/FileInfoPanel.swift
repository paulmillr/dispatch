import DispatchCore
import SwiftUI

// The parts of what an opened file's "…" (`FilePreviewInfo`) and a commit's buttons (`GitCommitInfo`) open.

struct FileInfoPanel<Content: View>: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography
    /// Nil: as wide as its lines, which then wrap nowhere.
    var width: CGFloat? = 340
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 10) { content }
            .font(typography, .body).foregroundStyle(theme.muted)
            .padding(14).frame(width: width, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("file-info")
    }
}

struct FileInfoRule: View {
    @Environment(\.chatTheme) private var theme
    var body: some View { Rectangle().fill(theme.border).frame(height: 1) }
}

struct FileInfoToggle: View {
    @Environment(\.chatTheme) private var theme
    let title: String
    let identifier: String
    @Binding var isOn: Bool
    var body: some View {
        Toggle(title, isOn: $isOn).toggleStyle(.checkbox).foregroundStyle(theme.ink).fixedSize()
            .accessibilityIdentifier(identifier)
    }
}

/// A line of text and what copies it, which then says so.
struct FileInfoCopy: View {
    let text: String
    let title: String
    var help: String? = nil
    let identifier: String
    let copy: () -> Void
    @State private var copied = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(verbatim: TextRendering.visible(text))
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityIdentifier(identifier + "-text")
            Button(copied ? "Copied" : title) { copy(); copied = true }
                .buttonStyle(FilePreviewButtonStyle(prominent: false))
                .help(help ?? title)
                .accessibilityLabel(title)
                .accessibilityIdentifier(identifier)
        }
    }
}

/// The "…" at a file bar's end and the panel it opens.
struct FileInfoButton<Panel: View>: View {
    @Environment(\.chatTheme) private var theme
    @Binding var shown: Bool
    var help = "View options and details"
    @ViewBuilder let panel: () -> Panel

    var body: some View {
        Button { shown.toggle() } label: { Image(systemName: "ellipsis").font(.system(size: 12)).frame(width: 14, height: 14) }
            .buttonStyle(FilePreviewIconButtonStyle(on: shown))
            .help(help)
            .accessibilityLabel("View options and details")
            .accessibilityIdentifier("file-more")
            .popover(isPresented: $shown) {
                panel()
                    .flatBackground(theme.sidebar)
                    .preferredColorScheme(theme.isDark ? .dark : .light)
            }
    }
}
