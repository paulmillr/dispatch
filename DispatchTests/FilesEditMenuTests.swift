import AppKit
import DispatchCore
import XCTest
@testable import DispatchApp

/// Edit in the file list's menu (`FilesSession.edit`): which files offer it, and that it opens the editor on a file not
/// yet previewed without leaving unsaved edits elsewhere unasked.
@MainActor
final class FilesEditMenuTests: RecordedCase {
    private let base = "/Users/ivan/src/api"

    private func fixture() async throws -> (FilesSession, FakeFilesSource) {
        let source = FakeFilesSource()
        source.home = "/Users/ivan"
        source.directory(base)
        for (name, text) in ["a.txt": "a", "b.swift": "let b = 1", "Makefile": "all:", "logo.png": "png", "icon.svg": "<svg/>"] {
            source.file(base + "/" + name, text)
        }
        source.directory(base + "/src")
        let session = FilesSession(id: System.uuid())
        session.availability = .available(source)
        session.home = source.home
        session.pinnedRoot = base
        session.listings[base] = FileListingState(listing: try await source.list(base, hidden: true), loadedAt: System.date())
        return (session, source)
    }

    private func row(_ name: String, in session: FilesSession) throws -> FilesRow {
        try XCTUnwrap(session.rows(root: base, settingHidden: true).first { $0.title == name })
    }

    func testEditIsOfferedForWhatMayBeText() async throws {
        let (session, source) = try await fixture()
        for (name, offered) in [("a.txt", true), ("b.swift", true), ("Makefile", true), ("icon.svg", true), ("logo.png", false), ("src", false)] {
            XCTAssertEqual(session.canEdit(try row(name, in: session)), offered, name)
        }
        source.readOnly = true
        XCTAssertFalse(session.canEdit(try row("a.txt", in: session)), "a host that takes no writes")
    }

    func testEditOpensTheEditorAndAsksAboutUnsavedEdits() async throws {
        let (session, source) = try await fixture()
        // Straight from the list, nothing previewed before.
        session.edit(try row("a.txt", in: session))
        try await TestSupport.eventually { session.editor?.edit.path == self.base + "/a.txt" }
        XCTAssertEqual(session.selection, [base + "/a.txt"])
        XCTAssertEqual(session.preview?.path, base + "/a.txt")
        let first = try XCTUnwrap(session.editor)
        first.text.insertText("x", replacementRange: NSRange(location: 0, length: 0))
        XCTAssertEqual(session.unsavedEdit, "a.txt")

        // Another file: asked first, and Cancel keeps the text.
        session.edit(try row("b.swift", in: session))
        XCTAssertNotNil(session.leaving)
        XCTAssertTrue(session.editor === first)
        session.answerLeave(.cancel)
        XCTAssertEqual(session.unsavedEdit, "a.txt")
        // On one view the editor takes the list's place.
        session.splitNarrow = true
        session.edit(try row("b.swift", in: session))
        session.answerLeave(.discard)
        try await TestSupport.eventually { session.editor?.edit.path == self.base + "/b.swift" }
        XCTAssertTrue(session.narrowDetail)
        XCTAssertEqual(source.text(base + "/a.txt"), "a", "discarded, not written")
    }
}
