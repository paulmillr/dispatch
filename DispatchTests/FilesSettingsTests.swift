import XCTest
@testable import DispatchApp

final class FilesSettingsTests: RecordedCase {
    func testSettingsWithoutFilesFieldsTakeTheDefaults() throws {
        let decoded = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8))
        XCTAssertTrue(decoded.filesEnabled, "Files is on by default")
        XCTAssertTrue(decoded.filesDragAndDrop, "Drag and drop is on by default")
        XCTAssertTrue(decoded.filesShowHidden, "Hidden files show until hidden")
        XCTAssertTrue(decoded.filesPreviews, "Files previews until they are disabled")
        XCTAssertTrue(decoded.filesRenderMarkdown, "Markdown opens rendered")
        XCTAssertEqual(decoded, Preferences())
    }

    func testChangedFilesSettingsRoundTrip() throws {
        var changed = Preferences()
        changed.filesEnabled = false
        changed.filesDragAndDrop = false
        changed.filesShowHidden = false
        changed.filesPreviews = false
        changed.filesRenderMarkdown = false
        let decoded = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(changed))
        XCTAssertEqual(decoded, changed)
        XCTAssertFalse(decoded.filesEnabled)
        XCTAssertFalse(decoded.filesDragAndDrop)
        XCTAssertFalse(decoded.filesShowHidden)
        XCTAssertFalse(decoded.filesPreviews)
        XCTAssertFalse(decoded.filesRenderMarkdown)
    }

    @MainActor func testDragAndDropIsOffWithFiles() {
        let runtime = TerminalRuntime.shared, preferences = runtime.preferences
        defer { AppReplay.retire { runtime.preferences = preferences } }
        runtime.preferences.filesEnabled = true
        runtime.preferences.filesDragAndDrop = true
        XCTAssertTrue(FilesTransferSettings.enabled())
        runtime.preferences.filesEnabled = false
        XCTAssertFalse(FilesTransferSettings.enabled(), "the card's options are off with the card")
    }
}
