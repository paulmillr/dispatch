import AppKit
import SwiftUI

// Proposal: editing a text file in Files' preview (Mac). The preview stays read-only until Edit (the pencil, ⌘E); ⌘S
// alone writes. The header ends in the pencil, then Done, or Cancel and Save while there are unsaved edits (Cancel asks, J7). Unsaved edits are a dot by the name, in the header and in the list. A file that changed on disk under
// unsaved edits says so in a bar, and leaving them asks. The phone's screens are F3–F8 and I11 (mockups/Sources/FileEditor.swift).

enum FileEditorScreens {
    static let screens: [Screen] = [
        Screen("J4-edit-button", group: "editor", "The preview with Edit (⌘E) at its header's end") {
            window(FileEditor(state: .preview))
        },
        Screen("J5-editing", group: "editor", "Editing: the caret's line, a dot for unsaved edits, Save (⌘S)") {
            window(FileEditor(state: .edited), edited: true)
        },
        Screen("J5b-view-menu", group: "editor", "The \"…\" menu by the name: Wrap Lines and Line Numbers") {
            window(FileEditor(state: .edited, menu: true), edited: true)
                .overlay(alignment: .topLeading) {
                    MacMenu(items: [
                        MenuItem(title: "Wrap Lines"),
                        MenuItem(title: "Line Numbers", checked: true),
                    ], width: 170)
                    .offset(x: 764, y: 116)
                }
        },
        Screen("J6-edit-changed", group: "editor", "An agent changed the file under unsaved edits: Reload or Keep Mine") {
            window(FileEditor(state: .changed), edited: true)
        },
        Screen("J7-edit-unsaved", group: "editor", "Leaving unsaved edits asks") {
            window(FileEditor(state: .edited), edited: true)
                .overlay { Color.black.opacity(Chrome.palette.isDark ? 0.35 : 0.12).clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous)) }
                .overlay { UnsavedAlert() }
        },
        Screen("J8-new-file", group: "editor", "New File in a folder's or the list's menu") {
            window(FileEditor(state: .preview))
                .overlay(alignment: .topLeading) {
                    MacMenu(items: [
                        MenuItem(title: "New File", symbol: "doc.badge.plus", highlighted: true),
                        nil,
                        MenuItem(title: "Copy", symbol: "doc.on.doc", shortcut: "⌘C"),
                        MenuItem(title: "Copy Path", symbol: "link", shortcut: "⌥⌘C"),
                        MenuItem(title: "Download…", symbol: "arrow.down.circle"),
                    ], width: 220)
                    .offset(x: 150, y: 196)
                }
        },
        Screen("J8b-new-file-name", group: "editor", "New File: its name typed in the list; Return creates it and opens the editor") {
            window(FileEditor(state: .preview), nodes: naming)
        },
        Screen("J9-edit-states", group: "editor", "The editor's header in each state", staged: false) { EditorStates() },
    ]

    @MainActor private static func window(_ editor: FileEditor, edited: Bool = false, nodes: [FileNode]? = nil) -> some View {
        let tree = nodes ?? FilesTab.tree.map { node in
            var node = node
            if node.name == "Palette.swift" { node.edited = edited }
            return node
        }
        return FilesModes.window(tab: "Theme/Palette.swift", segment: .files) {
            FilesTab(nodes: tree, detail: AnyView(editor), transferring: false)
        }
    }

    /// The new file's row under the folder it goes in, its name typed so far.
    private static var naming: [FileNode] {
        var nodes = FilesTab.tree
        let folder = nodes.firstIndex { $0.name == "Theme" }!
        nodes.insert(FileNode(name: "Spacing.swift", depth: 2, naming: true), at: folder + 1)
        return nodes
    }
}

@MainActor private var p: SidebarPalette { Chrome.palette }
@MainActor private var t: AppTypography { Mock.typography }
@MainActor private var theme: ChatColors { ChatColors.current }
@MainActor private var onAccent: Color { p.isDark ? .black.opacity(0.85) : .white }

/// A row's name while it is typed, the part before the extension selected as Finder does.
struct FileNameField: View {
    let name: String
    var body: some View {
        let stem = (name as NSString).deletingPathExtension
        HStack(spacing: 0) {
            Text(stem).background(p.accent.opacity(0.35))
            Text(name.dropFirst(stem.count))
        }
        .font(t.font(.content)).foregroundStyle(p.ink).lineLimit(1).fixedSize()
        .padding(.horizontal, 5).padding(.trailing, 40)
        .frame(height: t.expanded(20))
        .background(RoundedRectangle(cornerRadius: 4).fill(theme.terminal))
        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(p.accent, lineWidth: 1.5))
    }
}

/// The preview's place while its file is edited: the preview's own header and text, never another layout.
struct FileEditor: View {
    enum State { case preview, clean, edited, saving, changed, offline, find, tooLarge, failed }
    let state: State
    /// The header's "…" menu is open.
    var menu = false
    var editing: Bool { state != .preview && state != .tooLarge }
    var dirty: Bool { editing && state != .clean }

    var body: some View {
        VStack(spacing: 0) {
            EditorHeader(state: state, menu: menu)
            theme.border.frame(height: 1)
            if let notice { EditorNotice(notice: notice) }
            EditorText(lines: dirty ? Self.edited : FilesTab.palette.map { ($0, nil) }, caretLine: editing ? 15 : nil)
        }
    }

    var notice: EditorNotice.Notice? {
        switch state {
        case .changed: .init(symbol: "exclamationmark.triangle", text: "Changed on disk just now", actions: ["Reload", "Keep Mine"])
        case .offline: .init(symbol: "wifi.slash", text: "studio is disconnected. Save when it is back.", actions: [])
        case .failed: .init(symbol: "exclamationmark.triangle", text: "Not saved: permission denied", actions: ["Try Again"])
        default: nil
        }
    }

    /// Palette.swift with one line changed; the caret stands after the edit (the text before it, the text after).
    static let edited: [(Code, Code?)] = FilesTab.palette.enumerated().map { index, line in
        guard index == 15 else { return (line, nil) }
        return (Code(pl("        selection: .accentColor."), fn("opacity"), pl("("), nu("0.24")), Code(pl(")")))
    }
}

struct EditorHeader: View {
    let state: FileEditor.State
    var menu = false
    var body: some View {
        let editor = FileEditor(state: state)
        HStack(spacing: 10) {
            HStack(spacing: 7) {
                Text("Palette.swift").font(t.font(.content)).foregroundStyle(theme.ink).lineLimit(1)
                if editor.dirty { Circle().fill(p.accent).frame(width: 7, height: 7) }
            }
            .fixedSize()
            HStack(spacing: 2) {
                IconButton { Image(systemName: "doc.on.doc").font(.system(size: 11)) }
                // How the text shows (wrap, line numbers): set once, so in a menu, away from Edit and Save.
                IconButton(on: menu) { Image(systemName: "ellipsis").font(.system(size: 11, weight: .medium)) }
            }
            Text(meta).font(t.font(.body)).foregroundStyle(theme.muted).lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if state == .find { find }
            // Where the file stands: Edit, then Done, or Cancel and Save while there is something to save.
            if editor.dirty {
                let savable = ![.offline, .saving, .changed].contains(state)
                HStack(spacing: 6) {
                    button("Cancel", filled: false, enabled: state != .saving)
                    button("Save", filled: savable, enabled: savable)
                }
            } else if editor.editing {
                button("Done", filled: false, enabled: true)
            } else {
                IconButton { Image(systemName: "pencil").font(.system(size: 12)) }
                    .opacity(state == .tooLarge ? 0.35 : 1)
            }
        }
        .padding(.leading, 14).padding(.trailing, editor.editing ? 10 : 14)
        .frame(height: FilesTab.headerHeight)
    }

    private var meta: String {
        switch state {
        case .preview, .clean: "572 B · modified 6m ago"
        case .saving: "Saving…"
        case .find: ""
        case .tooLarge: "14 MB · too large to edit"
        default: "Edited"
        }
    }

    private func button(_ title: String, filled: Bool, enabled: Bool) -> some View {
        Text(title).font(t.font(.body, weight: .semibold))
            .foregroundStyle(filled ? onAccent : theme.ink.opacity(enabled ? 0.9 : 0.4))
            .padding(.horizontal, 11).frame(height: 22)
            .background(Capsule().fill(filled ? p.accent : theme.ink.opacity(0.07)))
            .fixedSize()
    }

    /// FilePreviewDetail.findField.
    private var find: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(.system(size: 10)).foregroundStyle(theme.muted)
            Text("Color").foregroundStyle(theme.ink)
            Spacer(minLength: 0)
            Text("2 of 9").foregroundStyle(theme.muted)
        }
        .font(t.font(.label)).padding(.horizontal, 8).frame(width: 190, height: 22)
        .background(RoundedRectangle(cornerRadius: 5).fill(p.window))
        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(theme.border))
    }
}

/// One line under the header, over the text: what happened, and what to do about it.
struct EditorNotice: View {
    struct Notice { let symbol: String; let text: String; let actions: [String] }
    let notice: Notice
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: notice.symbol).font(.system(size: 11, weight: .medium)).foregroundStyle(p.warning)
            Text(notice.text).foregroundStyle(theme.ink).lineLimit(1)
            Spacer(minLength: 8)
            ForEach(notice.actions, id: \.self) { action in
                Text(action).foregroundStyle(theme.ink.opacity(0.9)).padding(.horizontal, 10).frame(height: 22)
                    .background { if Mock.glass { GlassCapsule() } else { RoundedRectangle(cornerRadius: 5).fill(theme.ink.opacity(0.07)) } }
            }
        }
        .font(t.font(.body))
        .padding(.leading, 14).padding(.trailing, 10).frame(height: 36)
        .background(p.warning.opacity(0.1))
        .overlay(alignment: .bottom) { theme.border.frame(height: 1) }
    }
}

/// SourcePreview's metrics exactly, so entering the editor moves nothing; the caret's line washed, its number in the ink.
struct EditorText: View {
    let lines: [(Code, Code?)]
    var caretLine: Int?
    var body: some View {
        let gutter = CGFloat(max(2, String(lines.count).count)) * CodeMetrics.digitWidth
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                HStack(alignment: .top, spacing: 0) {
                    Text("\(index + 1)").foregroundStyle(index == caretLine ? theme.ink : theme.muted)
                        .frame(width: gutter, alignment: .trailing).padding(.trailing, 10 + 14)
                    line.0.text.lineLimit(1).fixedSize()
                        .overlay(alignment: .trailing) {
                            if index == caretLine { p.accent.frame(width: 2, height: CodeMetrics.lineHeight).offset(x: 2) }
                        }
                    if let rest = line.1 { rest.text.lineLimit(1).fixedSize() }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, (CodeMetrics.rowHeight - CodeMetrics.lineHeight) / 2)
                .frame(minHeight: CodeMetrics.rowHeight, alignment: .topLeading)
                .padding(.horizontal, 14)
                .background(index == caretLine ? theme.ink.opacity(0.05) : .clear)
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(alignment: .topLeading) { theme.border.frame(width: 1).padding(.leading, 14 + gutter + 10) }
        .font(CodeMetrics.font())
        .clipped()
    }
}

/// The system's alert (NSAlert), drawn: Save is the default, Don't Save apart from it.
struct UnsavedAlert: View {
    var body: some View {
        let dark = Chrome.palette.isDark
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Save changes to “Palette.swift”?").font(.system(size: 13, weight: .bold))
                Text("Your edits are lost if you don’t save them.").font(.system(size: 12)).foregroundStyle(.secondary)
            }
            HStack(spacing: 8) {
                button("Don’t Save", color: .red)
                button("Cancel")
                button("Save", filled: true)
            }
        }
        .padding(18).frame(width: 300)
        .background(RoundedRectangle(cornerRadius: 22, style: .continuous).fill(dark ? Color(white: 0.16) : Color(white: 0.98)))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.5))
        .shadow(color: .black.opacity(0.4), radius: 30, y: 14)
    }
    private func button(_ title: String, color: Color = .primary, filled: Bool = false) -> some View {
        Text(title).font(.system(size: 13, weight: .medium)).lineLimit(1).fixedSize()
            .foregroundStyle(filled ? onAccent : color)
            .frame(maxWidth: .infinity).frame(height: 28)
            .background(Capsule().fill(filled ? p.accent : Color.primary.opacity(0.09)))
    }
}

/// J9: the header, with its notice, in each state over the text's first lines.
struct EditorStates: View {
    private let states: [(String, FileEditor.State)] = [
        ("Preview: Edit at the end", .preview), ("Editing, nothing to save", .clean),
        ("Unsaved edits", .edited), ("Saving", .saving),
        ("Changed on disk", .changed), ("Host disconnected", .offline),
        ("The save failed", .failed), ("Find while editing (⌘F)", .find),
        ("Over 2 MB: Edit off", .tooLarge),
    ]
    var body: some View {
        LazyVGrid(columns: [GridItem(.fixed(560), spacing: 28), GridItem(.fixed(560))], alignment: .leading, spacing: 24) {
            ForEach(Array(states.enumerated()), id: \.offset) { _, item in
                VStack(alignment: .leading, spacing: 8) {
                    Text(item.0).font(.system(size: 12, weight: .medium)).foregroundStyle(.secondary)
                    FileEditor(state: item.1)
                        .frame(width: 560, height: 132, alignment: .top)
                        .background(theme.terminal)
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(theme.border))
                }
            }
        }
        .padding(32)
        .background(Chrome.window)
    }
}
