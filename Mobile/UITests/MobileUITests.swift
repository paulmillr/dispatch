import XCTest

/// Taps the app running scripted demo hosts (`DISPATCH_MOBILE_SCRIPTED`): no network, no saved state.
@MainActor
final class MobileUITests: XCTestCase {
    // The test target shares the app's configured Pilot/stable prefix and signing suffix.
    static let targetBundleIdentifier = Bundle(for: MobileUITests.self).bundleIdentifier!
        .replacingOccurrences(of: ".mobile.uitests", with: ".mobile")

    override func setUp() {
        continueAfterFailure = false
    }

    private func launch(_ scripted: String = "1") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment["DISPATCH_MOBILE_SCRIPTED"] = scripted
        app.launch()
        return app
    }

    /// A screenshot attached to the result bundle.
    private func shot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// Without a host there is no New: the empty states' Add host is the one thing to do. With hosts New opens the
    /// section's sheet and the section stays selected underneath.
    func testNewOpensTheSectionsSheet() throws {
        let empty = launch("empty")
        XCTAssertTrue(empty.staticTexts["No hosts yet"].waitForExistence(timeout: 10))
        XCTAssertFalse(empty.buttons["new"].exists, "Add host alone")
        shot("first-run")
        empty.buttons["Agents"].tap()
        XCTAssertTrue(empty.staticTexts["No agents yet"].waitForExistence(timeout: 5))
        XCTAssertFalse(empty.buttons["new"].exists)
        empty.terminate()

        let app = launch()
        let new = app.buttons["new"]
        XCTAssertTrue(new.waitForExistence(timeout: 10))
        new.tap()
        XCTAssertTrue(app.staticTexts["New space"].waitForExistence(timeout: 5))
        app.buttons["Cancel"].tap()
        XCTAssertTrue(app.buttons["Spaces"].isSelected)
        app.buttons["Agents"].tap()
        XCTAssertTrue(app.buttons["New chat"].waitForExistence(timeout: 5))
        app.buttons["New chat"].tap()
        XCTAssertTrue(app.staticTexts["New chat"].waitForExistence(timeout: 5))
        app.buttons["Close"].tap()
        XCTAssertTrue(app.buttons["Agents"].isSelected)
    }

    /// M1d's Add host opens M8a; Create connects once, asks about the host key inside the sheet, and saves only
    /// once connected.
    func testCreateVerifiesThenSaves() throws {
        let app = launch("empty")
        XCTAssertTrue(app.staticTexts["No hosts yet"].waitForExistence(timeout: 10))
        shot("M1d")
        app.buttons["Add host"].tap()
        XCTAssertTrue(app.navigationBars["New host"].waitForExistence(timeout: 5))
        shot("M8a")
        let fields = app.textFields
        fields["studio"].tap()
        fields["studio"].typeText("box")
        fields["studio.tail3f.ts.net"].tap()
        fields["studio.tail3f.ts.net"].typeText("box.local")
        fields["alex"].tap()
        fields["alex"].typeText("alex")
        app.buttons["host-sign-in"].tap()
        app.buttons["Password"].tap()
        app.secureTextFields["Password"].tap()
        app.secureTextFields["Password"].typeText("pw")
        app.buttons["Create"].tap()
        XCTAssertTrue(app.staticTexts["Trust this host?"].waitForExistence(timeout: 5))
        shot("TOFU-in-M8a")
        app.buttons["Trust"].tap()
        let sheet = app.navigationBars["New host"]
        let gone = NSPredicate(format: "exists == false")
        expectation(for: gone, evaluatedWith: sheet)
        waitForExpectations(timeout: 5)
    }

    /// Import key takes the clipboard through the system's paste button, never a text view, and shows none of the key; a
    /// paste that is too long is refused. In the app switcher the sheet is covered, and it is back as it was on return.
    func testAPastedKeyIsImportedAndCoveredInTheAppSwitcher() throws {
        // A throwaway key (KeyStoreTests.ecdsaFile), never used to log in anywhere.
        let key = """
        -----BEGIN OPENSSH PRIVATE KEY-----
        b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAaAAAABNlY2RzYS
        1zaGEyLW5pc3RwMjU2AAAACG5pc3RwMjU2AAAAQQRrWxS7vE3owJb6QFz3kuUF+FBkB77k
        QPgZK6XSM6ut96nz0xiSxs6RqR50U2WCHE0t9WN2x+WJHnyTf8Ice9OuAAAAoC4tCg0uLQ
        oNAAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBGtbFLu8TejAlvpA
        XPeS5QX4UGQHvuRA+BkrpdIzq633qfPTGJLGzpGpHnRTZYIcTS31Y3bH5YkefJN/whx706
        4AAAAhAJkHxyI/cUv8mOVK8D/cjuG2horY0l/TGeWbtYnoWpe4AAAABHAyNTYBAgM=
        -----END OPENSSH PRIVATE KEY-----
        """
        let app = launch("empty")
        XCTAssertTrue(app.staticTexts["No hosts yet"].waitForExistence(timeout: 10))
        app.buttons["Add host"].tap()
        app.buttons["Import key…"].tap()
        let sheet = app.navigationBars["Import key"]
        XCTAssertTrue(sheet.waitForExistence(timeout: 5))
        XCTAssertEqual(app.textViews.count, 0, "nowhere to type or show a key")
        XCTAssertFalse(sheet.buttons["Import"].isEnabled)
        shot("Import key")
        UIPasteboard.general.string = String(repeating: "A", count: 64 * 1024 + 1)
        app.buttons["Paste"].tap()
        XCTAssertTrue(app.staticTexts["This is too large to be a private key."].waitForExistence(timeout: 5))
        UIPasteboard.general.string = key
        app.buttons["Paste"].tap()
        XCTAssertTrue(app.staticTexts["Pasted key"].waitForExistence(timeout: 5))
        shot("Import key, pasted")

        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 5))
        // The switcher: a drag from the bottom edge that rests halfway up.
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.999))
            .press(forDuration: 0.1, thenDragTo: springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)),
                   withVelocity: .slow, thenHoldForDuration: 1)
        shot("App switcher")
        app.activate()
        XCTAssertTrue(app.staticTexts["Pasted key"].waitForExistence(timeout: 5))
        shot("Back")

        sheet.buttons["Import"].tap()
        XCTAssertTrue(sheet.waitForNonExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["id_ecdsa"].waitForExistence(timeout: 5))
        shot("Imported")
    }

    func testTrustOnFirstUse() throws {
        let app = launch("trust")
        XCTAssertTrue(app.staticTexts["Trust this host?"].waitForExistence(timeout: 10))
        shot("TOFU")
        app.buttons["Trust"].tap()
        XCTAssertFalse(app.staticTexts["Trust this host?"].waitForExistence(timeout: 2))
    }

    func testHostKeyMismatch() throws {
        let app = launch("mismatch")
        XCTAssertTrue(app.staticTexts["Host key changed"].waitForExistence(timeout: 10))
        shot("TOFU-mismatch")
        app.buttons["Remove and retry"].tap()
        XCTAssertTrue(app.staticTexts["Trust this host?"].waitForExistence(timeout: 5))
    }
}
