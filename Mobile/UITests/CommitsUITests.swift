import XCTest

/// The Commits mode driven as a user does, on the Spaces sample's repository (`CommitsFixture`): the log, a commit unfolded in
/// it, its file's diff and source, back to the log, the uncommitted row unfolded as a commit is (its files, a file's diff and
/// source; `WorkingTreeSample`), and the search.
@MainActor
final class CommitsUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-DispatchTabsSample", "YES", "-DispatchTabsShow", "tab:tmux:app:1", "-DispatchTabsSegment", "files",
                               "-DispatchTabsFilesMode", "commits", "-appearance", "dark"]
        app.launch()
        return app
    }

    private func tap(_ element: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(element.waitForExistence(timeout: 10), "\(element)", file: file, line: line)
        element.tap()
    }

    private func row(_ app: XCUIApplication, _ subject: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", subject)).firstMatch
    }

    func testACommitItsFileAndBack() {
        let app = launch()
        let title = row(app, "Sidebar theme toggle and unread rows")
        tap(title)
        XCTAssertTrue(app.buttons["c81a2f4"].waitForExistence(timeout: 5), "it unfolds in place, its hash under its title")
        XCTAssertTrue(row(app, "Theme tokens: dark palette").exists, "the history goes on under it")
        tap(app.buttons["commit-author"])
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'alex@example.com'")).firstMatch.waitForExistence(timeout: 5))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.95)).tap()
        tap(app.buttons["commit-file-src/components/Sidebar.tsx"])
        XCTAssertTrue(app.staticTexts["Sidebar.tsx"].waitForExistence(timeout: 5))
        let hunk = app.staticTexts["@@ -1,20 +1,28 @@"]
        XCTAssertTrue(hunk.waitForExistence(timeout: 5), "the diff from its hunk")
        tap(app.buttons["Source"])
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: hunk)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Line 1,'")).firstMatch.exists,
                      "the whole file, numbered")
        // A swipe goes on to the commit's next file, which keeps Source.
        app.swipeLeft()
        XCTAssertTrue(app.staticTexts["ThemeToggle.tsx"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH '2 of 4'")).firstMatch.exists)
        XCTAssertTrue(app.buttons["Source"].firstMatch.isSelected)
        tap(app.buttons["Close file"])
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: app.scrollViews["commit-file-pager"])
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.buttons["c81a2f4"].waitForExistence(timeout: 5), "the commit is still open")
        tap(title)
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: app.buttons["c81a2f4"])
        waitForExpectations(timeout: 5)
    }

    func testSearchNarrows() {
        let app = launch()
        tap(app.buttons["Search commits"])
        let field = app.textFields["Search commits"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText("router")
        let gone = NSPredicate(format: "exists == false")
        expectation(for: gone, evaluatedWith: row(app, "Initial Vite scaffold"))
        waitForExpectations(timeout: 5)
        XCTAssertTrue(row(app, "Upgrade react-router to v7").exists)
        tap(app.buttons["Close search"])
        XCTAssertTrue(row(app, "Initial Vite scaffold").waitForExistence(timeout: 5))
    }

    /// The first row unfolds to the working tree's changes as a commit does: its files under their folders, a file's diff
    /// and its source, and back.
    func testNotCommittedOpensLikeACommit() {
        let app = launch()
        tap(app.buttons["commits-uncommitted"])
        XCTAssertTrue(app.descendants(matching: .any)["commit-files-total"].waitForExistence(timeout: 5), "the total heads the files")
        XCTAssertTrue(app.buttons["uncommitted-file-src/theme.ts"].exists, "a staged file")
        tap(app.buttons["uncommitted-file-src/components/Sidebar.tsx"])
        XCTAssertTrue(app.staticTexts["Sidebar.tsx"].waitForExistence(timeout: 5))
        let hunk = app.staticTexts["@@ -1,6 +1,9 @@"]
        XCTAssertTrue(hunk.waitForExistence(timeout: 5), "the diff from its hunk")
        tap(app.buttons["Source"])
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: hunk)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Line 1,'")).firstMatch.exists,
                      "the working tree's file, numbered")
        // The sheet is dragged down.
        let bar = app.staticTexts["Sidebar.tsx"].firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        bar.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.95)))
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: app.buttons["Close file"])
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.buttons["commits-uncommitted"].waitForExistence(timeout: 5))
    }
}
