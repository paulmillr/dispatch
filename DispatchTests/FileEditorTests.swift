import DispatchCore
import AppKit
import SwiftUI
import XCTest
@testable import DispatchApp

/// The same edits on every run.
private struct Seeded: RandomNumberGenerator {
    var state: UInt64
    mutating func next() -> UInt64 {
        state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
        return state ^ (state >> 29)
    }
}

/// Editing the previewed file (`FilesSession+Edit`, `FileEditor`): what typing does to the text, what is written and when,
/// and that unsaved edits are never left, replaced or written over without an answer.
@MainActor
final class FileEditorTests: RecordedCase {
    private let base = "/Users/ivan/src/api"

    private func session(_ source: FakeFilesSource, preview name: String) async throws -> FilesSession {
        let session = FilesSession(id: System.uuid())
        session.availability = .available(source)
        session.home = source.home
        session.pinnedRoot = base
        session.listings[base] = FileListingState(listing: try await source.list(base, hidden: true), loadedAt: System.date())
        try await select(name, in: session, source)
        return session
    }

    private func select(_ name: String, in session: FilesSession, _ source: FakeFilesSource) async throws {
        let entry = session.listings[base]?.entries.first { $0.name == name }
        session.selectionChanged(to: [FilesRow(id: base + "/" + name, parent: base, depth: 0, kind: .entry, entry: entry, title: name,
                                               modified: "", size: "")], anchor: nil)
        if let preview = session.preview, preview.name == name { await FilePreviewLoader.load(preview, from: source) }
    }

    private func edit(_ session: FilesSession) async throws -> FileEditor {
        session.startEdit()
        try await TestSupport.eventually { session.editor != nil }
        let editor = try XCTUnwrap(session.editor)
        show(editor)
        return editor
    }

    private func show(_ editor: FileEditor) {
        AppFont.register()
        let theme = ChatThemeStore.shared.current
        editor.show(theme: theme, metrics: FilePreviewMetrics.metrics(theme.typography), wrap: true, lineNumbers: true)
    }

    private func source(_ files: [String: String]) -> FakeFilesSource {
        let source = FakeFilesSource()
        source.home = "/Users/ivan"
        source.directory(base)
        for (name, text) in files { source.file(base + "/" + name, text) }
        return source
    }

    private func type(_ string: String, in editor: FileEditor) {
        editor.text.insertText(string, replacementRange: editor.text.selectedRange())
    }

    func testTypingIndentsUndoesAndSaves() async throws {
        let source = source(["a.swift": "struct A {\r\n  let x = 0.18\r\n}\r\n"])
        let session = try await session(source, preview: "a.swift")
        let editor = try await edit(session), text = editor.text
        XCTAssertEqual(text.string, "struct A {\n  let x = 0.18\n}\n")
        XCTAssertEqual(text.lineStarts, [0, 11, 26, 28])
        XCTAssertFalse(editor.edit.dirty)

        text.setSelectedRange(NSRange(location: 25, length: 0))
        text.insertNewline(nil)
        type("let y = \"q\"", in: editor)
        XCTAssertEqual(text.string, "struct A {\n  let x = 0.18\n  let y = \"q\"\n}\n", "indented, and the quotes stay straight")
        XCTAssertEqual(text.lineStarts, [0, 11, 26, 40, 42])
        XCTAssertTrue(editor.edit.dirty)
        XCTAssertEqual(session.unsavedEdit, "a.swift")
        text.insertTab(nil)
        XCTAssertTrue(text.string.contains("\"q\" \n"), "a tab stop of the file's two spaces")
        while text.undoManager?.canUndo == true { text.undoManager?.undo() }
        XCTAssertEqual(text.string, "struct A {\n  let x = 0.18\n}\n")
        XCTAssertFalse(editor.edit.dirty, "undone is nothing to save")

        // One digit for another: as long as it was, and the preview under the editor still shows it.
        text.setSelectedRange(NSRange(location: 23, length: 2))
        type("24", in: editor)
        let saved = await session.saveNow()
        XCTAssertTrue(saved)
        XCTAssertEqual(source.text(base + "/a.swift"), "struct A {\r\n  let x = 0.24\r\n}\r\n")
        guard case .text(let shown, _) = session.preview?.kind else { return XCTFail("no text") }
        XCTAssertEqual(shown, "struct A {\n  let x = 0.24\n}\n")
        XCTAssertEqual(session.preview?.revision, editor.edit.revision)
        session.finishEdit()
        XCTAssertNil(session.editor)
        XCTAssertNil(session.leaving)
    }

    func testAPasteIsPlainText() async throws {
        let session = try await session(source(["a.txt": "ab"]), preview: "a.txt")
        let editor = try await edit(session)
        let pasteboard = NSPasteboard(name: .init("yachts.dispatch.test.editor"))
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        pasteboard.setString("1\r\n2\r", forType: .string)
        editor.text.setSelectedRange(NSRange(location: 1, length: 0))
        XCTAssertTrue(editor.text.readSelection(from: pasteboard, type: .string))
        XCTAssertEqual(editor.text.string, "a1\n2\nb")
        XCTAssertEqual(editor.text.selectedRange(), NSRange(location: 5, length: 0))
        XCTAssertEqual(editor.text.readablePasteboardTypes, [.string])
    }

    func testUnsavedEditsAreLeftOnlyWithAnAnswer() async throws {
        let source = source(["a.txt": "a", "b.txt": "b"])
        let session = try await session(source, preview: "a.txt")
        var editor = try await edit(session)
        type("1", in: editor)
        // Another file: asked first, and the preview stays.
        try await select("b.txt", in: session, source)
        XCTAssertEqual(session.leaving?.name, "a.txt")
        XCTAssertEqual(session.preview?.name, "a.txt")
        session.answerLeave(.cancel)
        XCTAssertEqual(session.selection, [base + "/a.txt"])
        XCTAssertTrue(session.editor === editor)
        // The list on another folder, or nothing selected, keeps them without a question.
        session.selectionChanged(to: [], anchor: nil)
        session.pin("/Users/ivan/src")
        XCTAssertTrue(session.editor === editor)
        XCTAssertEqual(session.preview?.name, "a.txt")
        session.pinnedRoot = base

        try await select("b.txt", in: session, source)
        session.answerLeave(.save)
        try await TestSupport.eventually { session.preview?.name == "b.txt" }
        XCTAssertNil(session.editor)
        XCTAssertEqual(source.text(base + "/a.txt"), "1a")

        editor = try await edit(try await self.session(source, preview: "a.txt"))
        let other = try await self.session(source, preview: "a.txt")
        editor = try await edit(other)
        type("2", in: editor)
        try await select("b.txt", in: other, source)
        other.answerLeave(.discard)
        XCTAssertEqual(other.preview?.name, "b.txt")
        XCTAssertNil(other.editor)
        XCTAssertEqual(source.text(base + "/a.txt"), "1a")
    }

    func testASaveThatFailsKeepsTheTextAndTheFile() async throws {
        let source = source(["a.txt": "a", "b.txt": "b"])
        let session = try await session(source, preview: "a.txt")
        let editor = try await edit(session)
        type("1", in: editor)
        source.failures["save"] = .permissionDenied(base + "/a.txt")
        try await select("b.txt", in: session, source)
        session.answerLeave(.save)
        try await TestSupport.eventually { editor.edit.notice != nil }
        XCTAssertEqual(editor.edit.notice, .failed("No permission to write a.txt."))
        try await TestSupport.eventually { session.selection == [self.base + "/a.txt"] }
        XCTAssertEqual(session.preview?.name, "a.txt")
        XCTAssertEqual(editor.text.string, "1a")
        XCTAssertEqual(source.text(base + "/a.txt"), "a")
    }

    func testAnAgentsEditUnderUnsavedOnes() async throws {
        let source = source(["a.txt": "a"])
        let session = try await session(source, preview: "a.txt")
        let editor = try await edit(session)
        func agentWrites(_ text: String, at seconds: TimeInterval) async throws {
            source.file(base + "/a.txt", text, modified: Date(timeIntervalSince1970: 1_760_000_000 + seconds))
            session.listings[base] = FileListingState(listing: try await source.list(base, hidden: true), loadedAt: System.date())
            session.checkEdit()
        }
        // Nothing typed yet: the editor follows the file.
        try await agentWrites("theirs", at: 10)
        try await TestSupport.eventually { editor.edit.generation == 1 }
        show(editor)
        XCTAssertEqual(editor.text.string, "theirs")
        XCTAssertFalse(editor.text.undoManager?.canUndo ?? true)

        type("mine ", in: editor)
        try await agentWrites("theirs again", at: 20)
        try await TestSupport.eventually { editor.edit.notice == .changed }
        XCTAssertEqual(editor.text.string, "mine theirs")
        session.leaveEdit {}
        XCTAssertEqual(session.leaving?.savable, false, "Save is not offered before that is answered")
        session.answerLeave(.cancel)
        editor.edit.keepMine()
        let kept = await session.saveNow()
        XCTAssertTrue(kept)
        XCTAssertEqual(source.text(base + "/a.txt"), "mine theirs")
    }

    func testAnEditNeverFollowsTheTabToAnotherHost() async throws {
        let source = source(["a.txt": "a"]), other = self.source(["a.txt": "other host"])
        other.hostLabel = "studio"
        let session = try await session(source, preview: "a.txt")
        let editor = try await edit(session)
        type("1", in: editor)
        session.availability = .available(other)
        let saved = await session.saveNow()
        XCTAssertFalse(saved)
        XCTAssertEqual(other.text(base + "/a.txt"), "other host")
    }

    func testNewFile() async throws {
        let source = source(["a.txt": "a"])
        let session = try await session(source, preview: "a.txt")
        session.beginNewFile(in: base)
        let rows = session.rows(root: base, settingHidden: true)
        XCTAssertEqual(rows.map(\.kind), [.naming, .entry])
        session.createFile("a/b")
        XCTAssertEqual(session.newFile?.problem, "A name cannot contain “/”")
        session.createFile("a.txt")
        try await TestSupport.eventually { session.newFile?.problem == "a.txt already exists." }
        XCTAssertEqual(source.text(base + "/a.txt"), "a")
        session.createFile("b.swift")
        try await TestSupport.eventually { session.editor != nil }
        XCTAssertNil(session.newFile)
        XCTAssertEqual(source.text(base + "/b.swift"), "")
        XCTAssertEqual(session.selection, [base + "/b.swift"])
        let editor = try XCTUnwrap(session.editor)
        show(editor)
        type("let a = 1", in: editor)
        let saved = await session.saveNow()
        XCTAssertTrue(saved)
        XCTAssertEqual(source.text(base + "/b.swift"), "let a = 1")
        session.beginNewFile(in: base)
        session.cancelNewFile()
        XCTAssertNil(session.newFile)
    }

    func testWhatCanBeEdited() async throws {
        let source = source(["a.txt": "a", "big.txt": String(repeating: "line\n", count: 500_000)])
        source.file(base + "/data", Data([0, 1, 2]))
        let session = try await session(source, preview: "a.txt")
        XCTAssertEqual(session.editAccess, .allowed)
        source.readOnly = true
        guard case .refused = session.editAccess else { return XCTFail("a read-only host") }
        session.startEdit()
        XCTAssertFalse(session.editorOpening)
        source.readOnly = false
        try await select("big.txt", in: session, source)
        XCTAssertEqual(session.editAccess, .refused("Files over 2 MB cannot be edited here."))
        try await select("data", in: session, source)
        XCTAssertEqual(session.editAccess, .none)
    }

    /// The numbers and the colours follow each edit without reading the whole text again: whatever is typed, they are what
    /// a new editor makes of the same text.
    func testLineStartsAndColoursFollowAnyEdit() async throws {
        var random = Seeded(state: 7)
        let session = try await session(source(["a.swift": "/* a */ let b = \"c\"\nfunc d() { return 1 }\n"]), preview: "a.swift")
        let editor = try await edit(session), text = editor.text
        let pieces = ["\n", "/*", "*/", "\"", "let ", "x", "9", "\n\n// c\n", "é", " ", "func f()", "\u{1F600}"]
        func colours(_ view: FileEditorTextView) -> [String] {
            let length = (view.string as NSString).length
            return (0..<length).map { index in
                let colour = view.layoutManager?.temporaryAttribute(.foregroundColor, atCharacterIndex: index, effectiveRange: nil) as? NSColor
                return colour.map { "\($0)" } ?? "-"
            }
        }
        for step in 0..<120 {
            let string = text.string as NSString
            var range = NSRange(location: Int.random(in: 0...string.length, using: &random), length: 0)
            range.length = Int.random(in: 0...min(6, string.length - range.location), using: &random)
            range = string.length == 0 ? NSRange() : string.rangeOfComposedCharacterSequences(for: range)
            text.insertText(step % 3 == 0 ? "" : pieces.randomElement(using: &random)!, replacementRange: range)
            if step % 17 == 0 { text.undoManager?.undo() }
            let now = text.string as NSString
            var starts = [0]
            for index in 0..<now.length where now.character(at: index) == 0x0A { starts.append(index + 1) }
            XCTAssertEqual(text.lineStarts, starts, "step \(step)")
            let edit = try await FileEdit.open(self.base + "/a.swift") { self.source(["a.swift": now as String]) }
            let fresh = FileEditor(edit)
            show(fresh)
            XCTAssertEqual(colours(text), colours(fresh.text), "step \(step): \(now)")
            if text.lineStarts != starts || colours(text) != colours(fresh.text) { return }
        }
    }

    func testClosingNamesUnsavedEdits() {
        let one = AppDelegate.closeConfirmation(.tab("api"), programs: nil, copies: 0, edits: ["a.txt"])
        XCTAssertEqual(one.information, "“a.txt” has unsaved edits, which are lost.")
        let both = AppDelegate.closeConfirmation(.quit, programs: ["vim"], copies: 0, edits: ["a.txt", "b.txt"])
        XCTAssertEqual(both.information, "“vim” is still running in Dispatch's tabs. Quitting ends it. 2 files have unsaved edits, "
            + "which are lost. tmux sessions keep running.")
    }

    // MARK: On screen

    func testTheEditorOnScreen() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let source = source(["Palette.swift": "import SwiftUI\n\n/// Colours by role.\nstruct Palette {\n    var text: Color\n    let alpha = 0.18\n}\n"])
        let session = try await session(source, preview: "Palette.swift")
        let window = NSWindow(contentRect: NSRect(x: 120, y: 120, width: 760, height: 420), styleMask: [.titled, .resizable],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: FilePreviewPane(session: session))
        addTeardownBlock { @MainActor in try await AppReplay.retire {
            window.close()
            window.contentView = nil
        } }
        func shows(_ identifier: String) -> Bool { !PresentationTestSupport.accessibilityFrames(identifier, in: window).isEmpty }
        // A click in a window that is not key yet only makes it key.
        try await TestSupport.eventually(diagnostic: "the test window did not become key") {
            NSApp.activate(ignoringOtherApps: true); window.makeKeyAndOrderFront(nil)
            return NSApp.keyWindow === window && shows("file-preview-edit")
        }
        XCTAssertTrue(shows("file-more"))
        try click("file-preview-edit", in: window)
        try await TestSupport.eventually(diagnostic: """
            editor \(session.editor != nil), opening \(session.editorOpening), problem \(session.editProblem ?? "none"), \
            shown \(session.editor?.text.window === window), keyboard \(String(describing: window.firstResponder)), \
            key \(NSApp.keyWindow === window), active \(NSApp.isActive)
            """) { session.editor?.text.window === window && window.firstResponder === session.editor?.text }
        let editor = try XCTUnwrap(session.editor)
        // Both from the start, Save off while the file is as it was.
        try await TestSupport.eventually { shows("file-edit-cancel") && shows("file-edit-save") }
        XCTAssertFalse(shows("file-preview-edit") || shows("file-edit-unsaved"))
        XCTAssertFalse(editor.edit.savable)
        try click("file-edit-save", in: window)
        XCTAssertFalse(editor.edit.saving, "an unchanged file is not written")
        editor.text.setSelectedRange((editor.text.string as NSString).range(of: "18"))
        type("24", in: editor)
        try await TestSupport.eventually { shows("file-edit-save") && shows("file-edit-cancel") && shows("file-edit-unsaved") }
        XCTAssertTrue(editor.edit.savable)
        XCTAssertEqual(editor.text.currentLine, 6)
        _ = try await PresentationTestSupport.capture(window, named: "file-editor-edited", in: "files-audit")

        source.file(base + "/Palette.swift", "theirs")
        await editor.edit.check()
        try await TestSupport.eventually { shows("file-edit-reload") && shows("file-edit-keep-mine") }
        _ = try await PresentationTestSupport.capture(window, named: "file-editor-changed", in: "files-audit")
        try click("file-edit-keep-mine", in: window)
        try await TestSupport.eventually { !shows("file-edit-notice") }
        let key = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0,
                                                 windowNumber: window.windowNumber, context: nil, characters: "s",
                                                 charactersIgnoringModifiers: "s", isARepeat: false, keyCode: 1))
        XCTAssertTrue(window.performKeyEquivalent(with: key))
        try await TestSupport.eventually { !shows("file-edit-unsaved") }
        XCTAssertFalse(editor.edit.savable)
        XCTAssertTrue(source.text(base + "/Palette.swift")?.contains("0.24") == true)
        try click("file-edit-cancel", in: window)
        try await TestSupport.eventually { session.editor == nil && shows("file-preview-edit") }
        _ = try await PresentationTestSupport.capture(window, named: "file-editor-left", in: "files-audit")
    }

    private func click(_ identifier: String, in window: NSWindow, file: StaticString = #filePath, line: UInt = #line) throws {
        let frame = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(identifier, in: window).first,
                                  "No \(identifier)", file: file, line: line)
        try PresentationTestSupport.click(window, at: NSPoint(x: frame.midX, y: frame.midY), file: file, line: line)
    }
}
