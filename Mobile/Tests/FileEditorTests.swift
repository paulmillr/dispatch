import DispatchCore
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// Editing a file on the phone and iPad (docs/ios.md, Files): what the keys do to the text, saving through the helper,
/// edits kept when nobody could be asked, New File, and the screen around them.
@MainActor
final class FileEditorTests: RecordedCase {
    /// Files in a folder of the fixture host, through its helper with the app's own grant: `/w/a.txt` is below the folder.
    final class Folder: MobileFilesSource {
        let source: HelperMobileFilesSource
        let root: String

        @MainActor init(_ files: [String: String]) async throws {
            root = try await TestSupport.work() + "/edit-" + System.uuid().uuidString
            source = HelperMobileFilesSource(route: try await TestSupport.open(capabilities: HelperGrant.capabilities).route, host: "mba2")
            let root = root
            TestSupport.temporary(root)
            _ = try await AppReplay.call("test.edit.files", root) {
                for (path, text) in files {
                    let url = URL(fileURLWithPath: root + path)
                    try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                    try Data(text.utf8).write(to: url)
                }
                return AppReplay.Nothing()
            }
        }

        var route: UInt64? { source.route }
        var hostLabel: String? { source.hostLabel }
        func list(_ path: String, hidden: Bool) async throws -> FileListing { try await source.list(root + path, hidden: hidden) }
        func read(_ path: String, offset: UInt64, length: UInt64?, revision: FileRevision?) async throws -> (data: Data, revision: FileRevision) {
            try await source.read(root + path, offset: offset, length: length, revision: revision)
        }
        func save(_ path: String, data: Data, expected: FileRevision?) async throws -> FileRevision {
            try await source.save(root + path, data: data, expected: expected)
        }
    }

    private let path = "/w/theme.swift"
    private let source = "struct Theme {\n  let alpha = 0.18\n}\n"

    private func scratch() -> FileEditRecovery {
        let folder = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("file-edits-" + UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: folder) }
        return FileEditRecovery(directory: folder)
    }

    private func files(_ files: [String: String]) async throws -> Folder {
        try await Folder(files)
    }

    private func text(_ files: Folder, _ path: String) async throws -> String {
        String(decoding: try await files.read(path, offset: 0, length: nil, revision: nil).data, as: UTF8.self)
    }

    private func editor(_ files: Folder, _ path: String) async throws -> MobileFileEditor {
        let editor = MobileFileEditor(try await FileEdit.open(path) { files })
        editor.show(size: 12, numbers: true)
        return editor
    }

    /// As the keyboard does: asked first, then inserted.
    private func type(_ string: String, in view: FileEditTextView) {
        let range = view.selectedRange
        if view.textView(view, shouldChangeTextIn: range, replacementText: string) {
            view.textStorage.replaceCharacters(in: range, with: string)
            view.selectedRange = NSRange(location: range.location + string.utf16.count, length: 0)
            view.textViewDidChange(view)
        }
    }

    func testKeysAndSaving() async throws {
        let files = try await files([path: source.replacingOccurrences(of: "\n", with: "\r\n")])
        let editor = try await editor(files, path), view = editor.view
        XCTAssertEqual(view.text, source)
        XCTAssertEqual(view.indent, "  ")
        view.selectedRange = NSRange(location: 33, length: 0)
        type("\n", in: view)
        type("let beta = 1", in: view)
        XCTAssertEqual(view.text, "struct Theme {\n  let alpha = 0.18\n  let beta = 1\n}\n", "Return keeps the indentation")
        view.wrap("(", ")")
        type("x", in: view)
        XCTAssertTrue(view.text.contains("let beta = 1(x)\n"), "the caret is inside the pair")
        type("\r\n", in: view)
        XCTAssertFalse(view.text.utf16.contains(0x0D), "a pasted CRLF is a newline")
        XCTAssertTrue(editor.edit.dirty)

        let saved = await editor.edit.save()
        XCTAssertTrue(saved, "\(String(describing: editor.edit.notice))")
        let written = try await text(files, path)
        XCTAssertEqual(written, view.text.replacingOccurrences(of: "\n", with: "\r\n"), "the file keeps its line ends")
        XCTAssertFalse(editor.edit.dirty)
        XCTAssertNil(editor.unsaved)

        // Another program's edit is never written over unasked.
        let other = try await FileEdit.open(path) { files }
        other.current = { "theirs\n" }
        other.edited("theirs\n")
        let theirs = await other.save()
        XCTAssertTrue(theirs)
        type("mine", in: view)
        let refused = await editor.edit.save()
        XCTAssertFalse(refused)
        XCTAssertEqual(editor.edit.notice, .changed)
        let kept = try await text(files, path)
        XCTAssertEqual(kept, "theirs\r\n")
    }

    /// An empty last line has its number whole: the text is set before the view has its size, and grows as its lines wrap
    /// into it.
    func testTheEmptyLastLineHasItsRoom() async throws {
        let scene = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(scene))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        for lines in [2, 12] {
            let view = FileEditTextView(), host = UIView()
            host.addSubview(view)
            view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            window.addSubview(host)
            view.style(size: 12, numbers: true)
            view.show(String(repeating: "a line long enough to wrap onto a second row of the phone\n", count: lines), language: "text")
            host.frame = window.bounds
            try await TestSupport.eventually { view.contentSize.height > CGFloat(lines) * 2 * FileCodeView.Metrics(size: 12).row }
            view.layoutIfNeeded()
            let row = FileCodeView.Metrics(size: 12).row
            XCTAssertEqual(view.lastLine.text, "\(lines + 1)")
            XCTAssertEqual(view.lastLine.frame.minY, view.textContainerInset.top + CGFloat(lines) * 2 * row, accuracy: 0.5, "after every wrapped row")
            XCTAssertEqual(view.lastLine.frame.height, row, accuracy: 0.5, "all of its row")
            // Typed in, the line is text like the others, and its number is drawn with it.
            view.selectedRange = NSRange(location: view.textStorage.length, length: 0)
            type("x", in: view)
            view.layoutIfNeeded()
            XCTAssertTrue(view.lastLine.isHidden)
            type("\n", in: view)
            view.layoutIfNeeded()
            XCTAssertEqual(view.lastLine.text, "\(lines + 2)")
            host.removeFromSuperview()
        }
    }

    /// The colours follow the typing: as a new editor paints the same text.
    func testColoursFollowTheTyping() async throws {
        let files = try await files([path: source])
        let view = try await editor(files, path).view
        func colours(_ view: FileEditTextView) -> [UIColor?] {
            (0..<view.textStorage.length).map { view.textStorage.attribute(.foregroundColor, at: $0, effectiveRange: nil) as? UIColor }
        }
        for (location, length, string) in [(0, 0, "/* "), (12, 0, "*/"), (3, 6, ""), (20, 2, "\""), (30, 0, "\"let"), (0, 3, "")] {
            view.selectedRange = NSRange(location: location, length: length)
            type(string, in: view)
            let fresh = FileEditTextView()
            fresh.style(size: 12, numbers: true)
            fresh.show(view.text, language: "swift")
            XCTAssertEqual(colours(view), colours(fresh), view.text)
        }
    }

    func testUnsavedEditsAreKeptAndRestored() async throws {
        let files = try await files([path: source]), recovery = scratch(), host = UUID()
        let editor = try await editor(files, path)
        type("// mine\n", in: editor.view)
        let unsaved = try XCTUnwrap(editor.unsaved)
        recovery.save(unsaved, host: host)
        XCTAssertNil(recovery.load(host: UUID(), path: path), "another host's file of the same path")
        XCTAssertNil(recovery.load(host: host, path: "/w/other.swift"))
        let saved = try XCTUnwrap(recovery.load(host: host, path: path))
        XCTAssertEqual(saved, unsaved)

        let preview = FilePreview(path: path, host: "mba2") { files }
        let restored = try await preview.restore(saved)
        XCTAssertEqual(restored.loaded, "// mine\n" + source)
        XCTAssertTrue(restored.savable, "the file is the one edited")
        let first = await restored.save()
        XCTAssertTrue(first)
        let again = try await preview.restore(saved)
        XCTAssertNil(again.notice == .changed ? nil : again.notice, "\(String(describing: again.notice))")
        XCTAssertEqual(again.notice, .changed, "the file moved on since: asked before anything is written")

        recovery.save(.init(path: path, text: "", format: .init(), edited: nil, date: System.date().addingTimeInterval(-FileEditRecovery.lifetime - 1)),
                      host: host)
        XCTAssertNil(recovery.load(host: host, path: path), "old ones go")
        recovery.save(unsaved, host: host)
        recovery.remove(host: host)
        XCTAssertNil(recovery.load(host: host, path: path))
    }

    func testNewFile() async throws {
        let files = try await files(["/w/a.txt": "a"])
        let browser = FilesBrowser(tab: FilesListingTests.ref, host: "mba2") { files }
        browser.follow(directory: "/w", repository: nil, home: nil)
        XCTAssertTrue(browser.canCreate)
        let made = try await browser.create("b.txt")
        XCTAssertEqual(made, "/w/b.txt")
        XCTAssertEqual(browser.preferences.created, made)
        XCTAssertEqual(browser.rows.map(\.name), ["a.txt", "b.txt"])
        for (name, words) in [("a.txt", "a.txt already exists."), ("a/b", "A name cannot contain “/”."), ("", "Type a name.")] {
            do {
                _ = try await browser.create(name)
                XCTFail("made \(name)")
            } catch { XCTAssertEqual(FileEdit.message(error, name: name), words) }
        }
        let kept = try await text(files, "/w/a.txt")
        XCTAssertEqual(kept, "a")
    }

    func testTheScreen() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let files = try await files([path: source]), recovery = scratch()
        let host = TabsHost(id: FilesListingTests.ref.host, name: "mba2", tint: .blue, system: nil, home: "/w", order: 0)
        func screen() -> some View {
            NavigationStack {
                FilePreviewScreen(preview: FilePreview(path: path, host: "mba2") { files }, host: host, root: "/w",
                                  actions: FilesPreviewActions(), fonts: .memory(), recovery: recovery)
            }
        }
        let (window, view) = try show(screen())
        defer { AppReplay.retire { window.isHidden = true } }
        // The text too, not the button alone: the tap reads the file again.
        try await TestSupport.eventually { self.labels(view).contains("Edit") && self.labels(view).contains { $0.hasPrefix("Line 3") } }
        try snapshot(window, "preview")
        try tap("Edit", in: view)
        try await TestSupport.eventually(diagnostic: "shows \(self.labels(view)), over it \(view.window?.rootViewController?.presentedViewController.map { self.labels($0.view) } ?? [])") {
            self.editorView(in: view) != nil
        }
        let text = try XCTUnwrap(editorView(in: view))
        try await TestSupport.eventually { self.labels(view).contains("Close editor") }
        XCTAssertFalse(labels(view).contains("Edit"))
        text.selectedRange = (text.text as NSString).range(of: "18")
        type("24", in: text)
        try await TestSupport.eventually { self.labels(view).contains { $0.contains("Edited") } }
        try snapshot(window, "edited")
        try tap("Save", in: view)
        try await TestSupport.eventually { self.labels(view).contains { $0.contains("No unsaved edits") } }
        let written = try await self.text(files, path)
        XCTAssertTrue(written.contains("0.24"))

        type("9", in: text)
        try await TestSupport.eventually { self.labels(view).contains { $0.contains("Edited") } }
        // The screen goes without a question: the edit is kept, and offered next time.
        window.rootViewController = nil
        try await TestSupport.eventually { recovery.load(host: host.id, path: self.path) != nil }
        let (second, again) = try show(screen())
        defer { AppReplay.retire { second.isHidden = true } }
        try await TestSupport.eventually { self.labels(again).contains("Restore") }
        try snapshot(second, "recovered")
        try tap("Restore", in: again)
        try await TestSupport.eventually { self.editorView(in: again)?.text.contains("0.249") == true }
    }

    // MARK: Helpers

    private func editorView(in view: UIView) -> FileEditTextView? {
        if let found = view as? FileEditTextView { return found }
        for sub in view.subviews { if let found = editorView(in: sub) { return found } }
        return nil
    }

    private func show(_ view: some View) throws -> (UIWindow, UIView) {
        let scene = try XCTUnwrap(TestSupport.windowScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.makeKeyAndVisible()
        return (window, host.view)
    }

    /// The window as drawn, into `DISPATCH_FILE_EDITOR_PNG` when it names a folder.
    private func snapshot(_ window: UIWindow, _ name: String) throws {
        guard let folder = ProcessInfo.processInfo.environment["DISPATCH_FILE_EDITOR_PNG"] else { return }
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in window.drawHierarchy(in: window.bounds, afterScreenUpdates: true) }
        try image.pngData()?.write(to: URL(fileURLWithPath: folder).appendingPathComponent(name + ".png"))
    }

    private func elements(_ view: UIView) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ element: NSObject) {
            if element.isAccessibilityElement { found.append(element) }
            for child in (element.accessibilityElements as? [NSObject]) ?? [] { walk(child) }
            if let view = element as? UIView { for sub in view.subviews { walk(sub) } }
        }
        walk(view)
        return found
    }

    private func labels(_ view: UIView) -> [String] { elements(view).compactMap(\.accessibilityLabel) }

    private func tap(_ label: String, in view: UIView) throws {
        let element = try XCTUnwrap(elements(view).first { $0.accessibilityLabel == label }, "no \(label) in \(labels(view))")
        XCTAssertTrue(element.accessibilityActivate(), "\(label) did not activate")
    }
}
