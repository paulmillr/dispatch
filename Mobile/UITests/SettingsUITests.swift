import XCTest

/// Settings (G1 to G5) driven as a user does: each pushed screen opens from its row, a choice there shows on the row
/// when coming back, and the colour scheme recolours the app at once. The choices are put back at the end.
@MainActor
final class SettingsUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["DISPATCH_MOBILE_SCRIPTED": "1"]
        app.launch()
        return app
    }

    private func tap(_ element: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(element.waitForExistence(timeout: 10), "\(element)", file: file, line: line)
        element.tap()
    }

    /// The back button of the pushed screen titled `title`: Spaces' bar behind the sheet holds buttons too (Done).
    private func back(_ app: XCUIApplication, from title: String) {
        tap(app.navigationBars[title].buttons.element(boundBy: 0))
    }

    private func openSettings(_ app: XCUIApplication) {
        tap(app.buttons["Edit"])
        tap(app.buttons["Settings"])
        XCTAssertTrue(app.navigationBars["Settings"].waitForExistence(timeout: 5))
    }

    /// An earlier run that stopped half way left its choices: back to the defaults first.
    private func reset(_ app: XCUIApplication) {
        // Not a launch argument, which would win over the choice made below.
        tap(app.segmentedControls.buttons["Dark"].firstMatch)
        if app.buttons["Color scheme, Ice"].waitForExistence(timeout: 2) { scheme("Dispatch", from: "Ice", in: app) }
        if app.buttons["Terminal font, Fira Code"].exists { font("Source Code Pro", from: "Fira Code", in: app) }
    }

    /// Settings › Color scheme: `name`, and back to Settings.
    private func scheme(_ name: String, from old: String, in app: XCUIApplication) {
        tap(app.buttons["Color scheme, \(old)"])
        tap(app.collectionViews.buttons[name].firstMatch)
        back(app, from: "Color scheme")
    }

    /// Settings › Terminal font: `name`, and back to Settings.
    private func font(_ name: String, from old: String, in app: XCUIApplication) {
        tap(app.buttons["Terminal font, \(old)"])
        XCTAssertTrue(app.navigationBars["Terminal font"].waitForExistence(timeout: 5))
        tap(app.buttons[name])
        XCTAssertTrue(app.buttons[name].isSelected)
        back(app, from: "Terminal font")
        XCTAssertTrue(app.buttons["Terminal font, \(name)"].waitForExistence(timeout: 5))
    }

    func testChoicesShowOnTheirRows() throws {
        let app = launch()
        openSettings(app)
        reset(app)

        font("Fira Code", from: "Source Code Pro", in: app)

        // The app takes the scheme's colours with Settings open (`SchemeColors`): the screens stay where they are.
        tap(app.buttons["Color scheme, Dispatch"])
        tap(app.collectionViews.buttons["Ice"].firstMatch)
        XCTAssertTrue(app.collectionViews.buttons["Ice"].firstMatch.isSelected)
        // The light side's own, offered at once: the app turns light in it, and back.
        XCTAssertFalse(app.buttons["Use Dark Now"].exists)
        tap(app.segmentedControls.buttons["Light"].firstMatch)
        XCTAssertTrue(app.collectionViews.buttons["Dispatch"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.collectionViews.buttons["Ice"].firstMatch.exists, "a dark scheme")
        tap(app.buttons["Use Light Now"])
        XCTAssertTrue(app.buttons["Use Light Now"].waitForNonExistence(timeout: 5))
        tap(app.segmentedControls.buttons["Dark"].firstMatch)
        tap(app.buttons["Use Dark Now"])
        XCTAssertTrue(app.buttons["Use Dark Now"].waitForNonExistence(timeout: 5))
        back(app, from: "Color scheme")
        XCTAssertTrue(app.buttons["Color scheme, Ice"].waitForExistence(timeout: 5))

        tap(app.buttons["Notifications, Sound"])
        XCTAssertTrue(app.navigationBars["Notifications"].waitForExistence(timeout: 5))
        // The screen asks iOS for permission (the first run only): allow it.
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow"]
        if allow.waitForExistence(timeout: 3) { allow.tap() }
        let text = app.switches["Show message text"]
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.switches.firstMatch.tap()
        back(app, from: "Notifications")
        XCTAssertTrue(app.buttons["Notifications, Sound, text"].waitForExistence(timeout: 5))

        // Put everything back for the next run.
        tap(app.buttons["Notifications, Sound, text"])
        app.switches["Show message text"].switches.firstMatch.tap()
        back(app, from: "Notifications")
        scheme("Dispatch", from: "Ice", in: app)
        font("Source Code Pro", from: "Fira Code", in: app)

        // Remove all data asks once, offering to keep the SSH keys; nothing is removed here.
        tap(app.buttons["Privacy & data"])
        let remove = app.buttons["settings-remove-all-data"]
        for _ in 0..<3 where !(remove.exists && remove.isHittable) { app.swipeUp() }
        tap(remove)
        XCTAssertTrue(app.buttons["Remove all data except SSH keys"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Remove all data"].exists)
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.12)).tap()
        XCTAssertTrue(app.buttons["Remove all data except SSH keys"].waitForNonExistence(timeout: 5))
        back(app, from: "Privacy & data")
        tap(app.navigationBars["Settings"].buttons["Done"])
    }

    /// Settings › Chat › Quick messages: one added and one deleted are saved as they change, and the defaults come back.
    func testQuickMessagesAreEditedInPlace() throws {
        let app = launch()
        openSettings(app)
        tap(app.buttons["Chat"])
        tap(app.buttons["settings-chat-quick-messages"])
        XCTAssertTrue(app.navigationBars["Quick messages"].waitForExistence(timeout: 5))
        let restore = app.buttons["settings-quick-messages-restore"]
        if restore.waitForExistence(timeout: 1) { restore.tap() }
        let fields = app.textFields.matching(identifier: "settings-quick-message")
        XCTAssertEqual(fields.count, 3)
        screenshot("quick-messages-settings")
        tap(app.buttons["settings-quick-messages-add"])
        XCTAssertTrue(fields.element(boundBy: 3).waitForExistence(timeout: 5))
        app.typeText("Fix this\n")
        XCTAssertTrue(restore.waitForExistence(timeout: 5))
        back(app, from: "Quick messages")
        let row = app.buttons["settings-chat-quick-messages"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertTrue(row.label.contains("4"), row.label)
        row.tap()
        XCTAssertTrue(fields.element(boundBy: 3).waitForExistence(timeout: 5))
        XCTAssertEqual(fields.element(boundBy: 3).value as? String, "Fix this")
        screenshot("quick-messages-settings-edited")
        tap(restore)
        XCTAssertTrue(restore.waitForNonExistence(timeout: 5))
        XCTAssertEqual(fields.count, 3)
    }

    private func screenshot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
