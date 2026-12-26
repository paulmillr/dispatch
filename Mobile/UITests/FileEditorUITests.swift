import XCTest

/// The file editor with the software keyboard, as a user meets it (docs/ios.md, Files): the Spaces sample's files, edited
/// in memory (`FilesSample`). What the keys do to the text and what is saved is `FileEditorTests`'.
@MainActor
final class FileEditorUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func launch(_ file: String?) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-DispatchTabsSample", "YES", "-DispatchTabsShow", "tab:tmux:app:2", "-DispatchTabsSegment", "files",
                               "-DispatchHardwareKeyboard", "NO", "-appearance", "dark"]
            + (file.map { ["-DispatchFilesPreview", $0] } ?? [])
        app.launch()
        return app
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testTypingSavingAndLeaving() {
        let app = launch("src/theme.ts")
        let edit = app.buttons["Edit"]
        XCTAssertTrue(edit.waitForExistence(timeout: 15))
        edit.tap()
        let text = app.textViews["file-editor"]
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "the editor takes the keyboard")
        XCTAssertFalse(app.buttons["Save"].isEnabled, "nothing to save")
        text.typeText("a")
        // The key row's: a pair around the caret, undone in one step.
        app.buttons["Braces"].tap()
        XCTAssertTrue((text.value as? String ?? "").hasPrefix("a{}"), "\(text.value ?? "")")
        attach(app, "editing")
        app.buttons["Undo"].tap()
        XCTAssertFalse((text.value as? String ?? "").hasPrefix("a{}"))
        XCTAssertTrue(app.buttons["Save"].isEnabled)

        // Close asks; keeping on editing keeps the text.
        app.buttons["Close editor"].tap()
        XCTAssertTrue(app.buttons["Discard Changes"].waitForExistence(timeout: 5))
        attach(app, "leaving")
        app.sheets.buttons["Save"].firstMatch.exists ? app.sheets.buttons["Save"].firstMatch.tap() : app.buttons["Save"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Edit"].waitForExistence(timeout: 5), "saved, and back in the preview")
        attach(app, "saved")
    }

    func testNewFileOpensInTheEditor() {
        let app = launch(nil)
        XCTAssertTrue(app.buttons["More"].firstMatch.waitForExistence(timeout: 15))
        app.buttons["More"].firstMatch.tap()
        app.buttons["New File…"].tap()
        let name = app.alerts.textFields.firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        name.typeText("spacing.ts")
        attach(app, "naming")
        app.alerts.buttons["Create"].tap()
        let text = app.textViews["file-editor"]
        XCTAssertTrue(text.waitForExistence(timeout: 5), "the file opens in the editor")
        text.typeText("let a = 1")
        app.buttons["Save"].tap()
        app.buttons["Close editor"].tap()
        XCTAssertTrue(app.buttons["Edit"].waitForExistence(timeout: 5), "nothing unsaved: no question")
        attach(app, "made")
    }
}
