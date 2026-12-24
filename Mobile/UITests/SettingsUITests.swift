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
        if app.buttons["Color scheme, Ice"].waitForExistence(timeout: 2) {
            tap(app.buttons["Color scheme, Ice"])
            tap(app.collectionViews.buttons["Dispatch"].firstMatch)
            back(app, from: "Color scheme")
        }
        if app.buttons["Font, Fira Code"].exists {
            tap(app.buttons["Font, Fira Code"])
            tap(app.buttons["Source Code Pro"])
            back(app, from: "Terminal font")
        }
    }

    /// Scrolls Settings until `element` is on screen.
    private func reveal(_ element: XCUIElement, in app: XCUIApplication) {
        for _ in 0..<4 where !(element.exists && element.isHittable) { app.swipeUp() }
    }

    func testChoicesShowOnTheirRows() throws {
        let app = launch()
        openSettings(app)
        reset(app)

        tap(app.buttons["Font, Source Code Pro"])
        XCTAssertTrue(app.navigationBars["Terminal font"].waitForExistence(timeout: 5))
        tap(app.buttons["Fira Code"])
        XCTAssertTrue(app.buttons["Fira Code"].isSelected)
        back(app, from: "Terminal font")
        XCTAssertTrue(app.buttons["Font, Fira Code"].waitForExistence(timeout: 5))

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

        reveal(app.buttons["Notifications, Sound"], in: app)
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
        reveal(app.buttons["Notifications, Sound, text"], in: app)
        tap(app.buttons["Notifications, Sound, text"])
        app.switches["Show message text"].switches.firstMatch.tap()
        back(app, from: "Notifications")
        app.swipeDown()
        app.swipeDown()
        tap(app.buttons["Color scheme, Ice"])
        tap(app.collectionViews.buttons["Dispatch"].firstMatch)
        back(app, from: "Color scheme")
        tap(app.buttons["Font, Fira Code"])
        tap(app.buttons["Source Code Pro"])
        back(app, from: "Terminal font")
        XCTAssertTrue(app.buttons["Color scheme, Dispatch"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Font, Source Code Pro"].exists)
        tap(app.navigationBars["Settings"].buttons["Done"])
    }
}
