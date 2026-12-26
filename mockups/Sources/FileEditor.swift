import SwiftUI

// Proposal: editing a text file on the iPhone and iPad (F3–F8, I11); the Mac's are J4–J9. The preview stays read-only
// until Edit (the pencil beside Find). While editing, Close and Save stand at the header's ends; Save alone writes.
// Unsaved text is kept on the device when the app leaves the screen, and offered when the file is opened again.

struct EditorDisc: View {
    let symbol: String
    var tinted = false
    var body: some View {
        Image(systemName: symbol).font(.body.weight(.semibold))
            .foregroundStyle(tinted ? Color.onAccent : .primary)
            .frame(width: 44, height: 44)
            .glassEffect(tinted ? .regular.tint(.dispatchPink).interactive() : .regular.interactive(), in: Circle())
    }
}

/// The preview's code with one line changed and the caret after it; the caret's line washed.
struct EditorCode: View {
    static let caretLine = 4
    var size: CGFloat = 12.5
    var body: some View {
        let lines = MockFiles.themeSource.components(separatedBy: "\n")
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                let current = index == Self.caretLine
                HStack(spacing: 12) {
                    Text("\(index + 1)").foregroundStyle(current ? AnyShapeStyle(.primary) : AnyShapeStyle(.tertiary))
                        .frame(width: 28, alignment: .trailing)
                    HStack(spacing: 0) {
                        Text(Syntax.color(current ? "const KEY = \"app.theme\"" : line)).lineLimit(1).fixedSize()
                        if current {
                            Rectangle().fill(Color.dispatchPink).frame(width: 2, height: 17)
                            Text(Syntax.color(";"))
                        }
                    }
                    Spacer(minLength: 0)
                }
                .font(.system(size: size, design: .monospaced))
                .frame(height: 19)
                .padding(.horizontal, 12)
                .background(current ? Color.primary.opacity(0.07) : .clear)
            }
        }
        .padding(.vertical, 8)
    }
}

/// What happened to the file, over its text, with what to do about it.
struct EditorBanner: View {
    let symbol: String
    let text: String
    let actions: [String]
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: symbol).foregroundStyle(Color.caution)
            Text(text).lineLimit(1).minimumScaleFactor(0.8)
            Spacer(minLength: 4)
            ForEach(actions, id: \.self) { action in
                Text(action).fontWeight(.semibold).foregroundStyle(Color.dispatchPink).fixedSize()
                    .padding(.horizontal, 6).frame(minHeight: 44)
            }
        }
        .font(.subheadline)
        .padding(.leading, 14).padding(.trailing, 8)
        .background(Color.caution.opacity(0.12), in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 12).padding(.top, 4)
    }
}

/// Over the keyboard: what code needs and the keyboard hides. Find is here too, the preview's disc being covered.
struct EditorKeys: View {
    var body: some View {
        HStack(spacing: 0) {
            ForEach(["arrow.uturn.backward", "arrow.uturn.forward", "arrow.right.to.line"], id: \.self) { symbol in
                Image(systemName: symbol).frame(maxWidth: .infinity)
            }
            ForEach(["{ }", "( )", "\" \""], id: \.self) { Text($0).font(.system(size: 15, design: .monospaced)).fixedSize().frame(maxWidth: .infinity) }
            ForEach(["magnifyingglass", "keyboard.chevron.compact.down"], id: \.self) { symbol in
                Image(systemName: symbol).frame(maxWidth: .infinity)
            }
        }
        .font(.system(size: 16, weight: .medium))
        .frame(height: 44)
        .glassEffect(.regular.interactive(), in: Capsule())
        .padding(.horizontal, 8).padding(.bottom, 6)
    }
}

/// The system's keyboard, drawn: a simulator with a hardware keyboard shows none.
struct MockKeyboard: View {
    @Environment(\.colorScheme) private var scheme
    private let rows = [Array("qwertyuiop"), Array("asdfghjkl"), Array("zxcvbnm")].map { $0.map(String.init) }
    var body: some View {
        VStack(spacing: 11) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                HStack(spacing: 6) {
                    if index == 1 { Spacer().frame(width: 12) }
                    if index == 2 { key(symbol: "shift").frame(width: 44) }
                    ForEach(row, id: \.self) { key($0) }
                    if index == 2 { key(symbol: "delete.left").frame(width: 44) }
                    if index == 1 { Spacer().frame(width: 12) }
                }
            }
            HStack(spacing: 6) {
                key("123", size: 16).frame(width: 92)
                key("space", size: 16)
                key(symbol: "return").frame(width: 92)
            }
        }
        .padding(.horizontal, 6).padding(.top, 10).padding(.bottom, 52)
        .background(scheme == .dark ? Color(white: 0.13) : Color(white: 0.84))
    }
    private func key(_ label: String = "", symbol: String? = nil, size: CGFloat = 23) -> some View {
        Group {
            if let symbol { Image(systemName: symbol).font(.system(size: 17)) } else { Text(label).font(.system(size: size)) }
        }
        .frame(maxWidth: .infinity).frame(height: 43)
        .background(scheme == .dark ? Color(white: 0.34) : .white, in: RoundedRectangle(cornerRadius: 8))
    }
}

struct FileEditorScreen: View {
    enum State { case edited, changed, unsaved, recovered }
    var state: State = .edited
    var body: some View {
        NavigationStack {
            VStack(spacing: 0) {
                if state == .changed { EditorBanner(symbol: "exclamationmark.triangle", text: "Changed on disk", actions: ["Reload", "Keep Mine"]) }
                if state == .recovered { EditorBanner(symbol: "clock.arrow.circlepath", text: "Unsaved edits, 14:02", actions: ["Discard", "Restore"]) }
                // Both ways, as the preview: a long line scrolls, never widens the screen.
                ScrollView([.vertical, .horizontal]) {
                    if state == .recovered {
                        CodeBlock(lines: MockFiles.themeSource.components(separatedBy: "\n"), language: "ts")
                            .padding(.vertical, 8)
                    } else {
                        EditorCode()
                    }
                }
                .scrollDisabled(true)
                .clipped()
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color.canvas)
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if state == .recovered {
                    HStack(spacing: 10) { Spacer(); EditorDisc(symbol: "pencil"); EditorDisc(symbol: "magnifyingglass") }
                        .padding(.horizontal, 16).padding(.bottom, 4)
                } else {
                    VStack(spacing: 0) { EditorKeys(); MockKeyboard() }
                }
            }
            .ignoresSafeArea(.container, edges: state == .recovered ? [] : .bottom)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    HStack(spacing: 12) {
                        if state == .recovered { BackPill(count: nil, title: "Files") } else { EditorDisc(symbol: "xmark") }
                        VStack(alignment: .leading, spacing: 1) {
                            HStack(spacing: 6) {
                                Text("theme.ts").font(.headline)
                                if state != .recovered { Circle().fill(Color.dispatchPink).frame(width: 7, height: 7) }
                            }
                            Text(state == .recovered ? "src · 1.8 KB · 25m ago" : "Edited").font(.caption).foregroundStyle(.secondary)
                        }
                        .lineLimit(1)
                    }
                    .frame(width: 402 - 52 - 44, alignment: .leading)
                }
                .sharedBackgroundVisibility(.hidden)
                ToolbarItem(placement: .topBarTrailing) {
                    if state == .recovered { EditorDisc(symbol: "ellipsis") }
                    else { EditorDisc(symbol: "checkmark", tinted: state != .changed).opacity(state == .changed ? 0.45 : 1) }
                }
                .sharedBackgroundVisibility(.hidden)
            }
        }
        .confirmationDialog("Save changes to “theme.ts”?", isPresented: .constant(state == .unsaved), titleVisibility: .visible) {
            Button("Save") {}
            Button("Discard Changes", role: .destructive) {}
            Button("Keep Editing", role: .cancel) {}
        }
    }
}

/// F8: New File, from the listing's "…" menu: its name, then the empty file opens in the editor.
struct NewFileScreen: View {
    @State private var name = "spacing.ts"
    @State private var asking = false
    var body: some View {
        HybridFilesScreen()
            .task { asking = true }
            .alert("New File", isPresented: $asking) {
                TextField("Name", text: $name)
                Button("Cancel", role: .cancel) {}
                Button("Create") {}
            } message: {
                Text("In web/src")
            }
    }
}

/// I11: the editor in the iPad's detail column, with a hardware keyboard: no key row.
struct PadStripEditor: View {
    var body: some View {
        HStack(spacing: 0) {
            PadSidebar()
            Rectangle().fill(Color(uiColor: .separator)).frame(width: 0.5).ignoresSafeArea()
            PadStripShell(mode: .files, selectedTab: 1) {
                HStack(spacing: 10) {
                    BarButton(symbol: "xmark")
                    Text("theme.ts").font(.subheadline.weight(.semibold))
                    Circle().fill(Color.dispatchPink).frame(width: 7, height: 7)
                    Text("Edited").font(.subheadline).foregroundStyle(.secondary)
                }
            } trailing: {
                BarButton(symbol: "arrow.uturn.backward"); BarButton(symbol: "arrow.uturn.forward")
                BarButton(symbol: "magnifyingglass"); BarButton(symbol: "checkmark", tinted: true)
            } content: {
                ScrollView { EditorCode(size: 14).frame(maxWidth: .infinity, alignment: .leading) }
            }
            .frame(maxWidth: .infinity)
        }
        .background(Color.canvas)
    }
}
