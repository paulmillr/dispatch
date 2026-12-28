import DispatchCore
import SwiftUI

/// What the "…" of a file's bar opens: how its text shows, its path with Copy Path, its size and date, and a Markdown file's
/// outline.
struct FilePreviewInfo: View {
    @Environment(\.chatTheme) private var theme
    @Environment(\.appTypography) private var typography
    let session: FilesSession
    let preview: FilePreviewState
    /// Nil where no text shows.
    var wrap: Binding<Bool>? = nil
    var lineNumbers: Binding<Bool>? = nil
    /// The Markdown shown, for its headings; `source`: as its source, where nothing folds.
    var document: FileMarkdownDocument? = nil
    var source = false
    let copyPath: () -> Void
    /// Goes to a heading.
    let open: (FileMarkdownDocument.Heading) -> Void

    var body: some View {
        FileInfoPanel {
            if let wrap, let lineNumbers {
                HStack(spacing: 18) {
                    FileInfoToggle(title: "Wrap lines", identifier: "file-info-wrap", isOn: wrap)
                    FileInfoToggle(title: "Line numbers", identifier: "file-info-line-numbers", isOn: lineNumbers)
                }
                FileInfoRule()
            }
            FileInfoCopy(text: preview.path, title: "Copy Path", help: "Copy path · ⌥⌘C", identifier: "file-info-copy-path", copy: copyPath)
            Text(verbatim: TextRendering.visible(FilesFormatting.meta(preview, now: System.date())))
                .help(modified.map { "Modified " + FilesFormatting.timestamp($0, now: System.date()) } ?? "")
                .accessibilityIdentifier("file-info-meta")
            if let document, !document.headings.isEmpty {
                FileInfoRule()
                outline(document)
            }
        }
    }

    private var modified: Date? { preview.revision?.modified ?? preview.entry?.modified }

    /// The headings, indented under the ones they belong to: each scrolls to its section, opening the folded ones around it.
    @ViewBuilder private func outline(_ document: FileMarkdownDocument) -> some View {
        let folded = document.folds(in: session.previewFolds[preview.path] ?? []), all = document.allFolded
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text("Outline")
                Spacer(minLength: 0)
                if !source {
                    Button("Fold All") { session.setFolds(all, at: preview.path) }
                        .disabled(all.isEmpty || folded == all)
                    Button("Unfold All") { session.setFolds([], at: preview.path) }
                        .disabled(folded.isEmpty)
                }
            }
            .buttonStyle(FilePreviewButtonStyle(prominent: false))
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(document.headings) { heading in
                        Button { open(heading) } label: {
                            Text(verbatim: heading.title).foregroundStyle(theme.ink)
                                .lineLimit(1).truncationMode(.tail)
                                .padding(.leading, CGFloat(min(heading.depth, 5)) * 14)
                                .padding(.horizontal, 6).padding(.vertical, 3)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .contentShape(Rectangle())
                                .hoverFill(RoundedRectangle(cornerRadius: 4))
                        }
                        .buttonStyle(.plain)
                        .accessibilityIdentifier("file-info-heading-\(heading.id)")
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(maxHeight: 320)
            .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("file-info-outline")
    }
}
