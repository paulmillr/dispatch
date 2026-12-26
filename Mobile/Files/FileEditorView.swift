import DispatchCore
import SwiftUI
import UIKit

/// A file being edited on the phone or iPad: `FileEdit` (what is saved, and what happened to the file) with its text view,
/// which keeps the undo, selection and scroll while the screen lays itself out again.
@MainActor @Observable final class MobileFileEditor {
    let edit: FileEdit
    @ObservationIgnored let view = FileEditTextView()
    @ObservationIgnored private var shown: Int?
    @ObservationIgnored private let language: String

    init(_ edit: FileEdit) {
        self.edit = edit
        language = SyntaxScanner.language(edit.name, profile: .mobile)
        view.accessibilityLabel = "\(edit.name), editing"
        view.changed = { [edit] text in edit.edited(text) }
    }

    func show(size: Double, numbers: Bool) {
        view.style(size: size, numbers: numbers)
        guard shown != edit.generation else { return }
        shown = edit.generation
        view.show(edit.loaded, language: language)
        edit.current = { [view] in view.textStorage.string }
    }

    /// What to keep of it should the app end (`FileEditRecovery`); nil without unsaved edits.
    var unsaved: FileEditRecovery.Saved? {
        guard edit.dirty else { return nil }
        return .init(path: edit.path, text: edit.current(), format: edit.format, edited: edit.revision, date: System.date())
    }
}

struct FileEditorBody: UIViewRepresentable {
    let editor: MobileFileEditor
    let fontSize: Double
    let numbers: Bool
    /// Read here, so a text read again from the host reaches the view.
    let generation: Int
    let save: () -> Void
    let finish: () -> Void

    /// The text view, taking the keyboard once as it comes into the window.
    final class Host: UIView {
        private var started = false

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil, !started, let text = subviews.first as? FileEditTextView else { return }
            started = true
            DispatchQueue.main.async { text.becomeFirstResponder() }
        }
    }

    func makeUIView(context: Context) -> Host { Host() }

    func updateUIView(_ host: Host, context: Context) {
        let view = editor.view
        if view.superview !== host {
            view.frame = host.bounds
            view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            host.addSubview(view)
        }
        view.save = save
        view.finish = finish
        editor.show(size: fontSize, numbers: numbers)
    }
}

/// Over the software keyboard: undo and redo, what code needs and the keyboard hides, find, and the way to put the
/// keyboard away. A hardware keyboard has all of it.
struct FileEditorKeyRow: View {
    let view: FileEditTextView

    private enum Glyph { case symbol(String), text(String) }

    var body: some View {
        HStack(spacing: 0) {
            key(.symbol("arrow.uturn.backward"), "Undo") { view.undoManager?.undo() }
            key(.symbol("arrow.uturn.forward"), "Redo") { view.undoManager?.redo() }
            key(.symbol("arrow.right.to.line"), "Indent") { view.indentSelection() }
            key(.text("{ }"), "Braces") { view.wrap("{", "}") }
            key(.text("( )"), "Parentheses") { view.wrap("(", ")") }
            key(.text("\" \""), "Quotes") { view.wrap("\"", "\"") }
            key(.symbol("magnifyingglass"), "Find in file") { view.findInteraction?.presentFindNavigator(showingReplace: false) }
            key(.symbol("keyboard.chevron.compact.down"), "Hide keyboard") { view.resignFirstResponder() }
        }
        .keyCapsule(height: CodeKeyRow.height)
        .frame(maxWidth: CodeKeyRow.maxWidth(idiom: UIDevice.current.userInterfaceIdiom))
        .padding(.horizontal, 8)
        .padding(.bottom, 6)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("file-editor-keys")
    }

    private func key(_ glyph: Glyph, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Group {
                switch glyph {
                case .symbol(let name): Image(systemName: name).font(.system(size: 16, weight: .medium))
                case .text(let text): Text(verbatim: text).font(.subheadline.monospaced())
                }
            }
            .lineLimit(1)
            .minimumScaleFactor(0.5)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(KeyCapsuleButtonStyle())
        .accessibilityLabel(label)
    }
}

/// What happened to a file, over its text, with what to do about it.
struct FileEditBanner: View {
    struct Action { let title: String; let run: () -> Void }
    let symbol: String
    let text: String
    var actions: [Action] = []
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: 8))
        layout {
            Label { Text(text).fittingLine() } icon: { Image(systemName: symbol).foregroundStyle(Color.caution) }
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .accessibilityIdentifier("file-edit-notice")
            HStack(spacing: 4) {
                ForEach(actions, id: \.title) { action in
                    Button(action.title, action: action.run)
                        .fontWeight(.semibold)
                        .foregroundStyle(Color.dispatchPink)
                        .fixedSize()
                        .padding(.horizontal, 6)
                        .frame(minHeight: 44)
                        .buttonStyle(.plain)
                }
            }
        }
        .font(.subheadline)
        .padding(.leading, 14)
        .padding(.trailing, 8)
        .background(Color.caution.opacity(0.12), in: RoundedRectangle(cornerRadius: 14))
        .padding(.horizontal, 12)
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
    }
}

/// A round glass button of the editor's header, bar and rail.
struct FileEditDisc: View {
    let symbol: String
    let label: String
    var tinted = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.body.weight(.semibold))
                .foregroundStyle(tinted ? Color.onAccent : .primary)
                .frame(width: 44, height: 44)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .glassEffect(tinted ? .regular.tint(.dispatchPink).interactive() : .regular.interactive(), in: Circle())
        .contentShape(.hoverEffect, Circle())
        .hoverEffect(.highlight)
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityLabel(label)
    }
}
