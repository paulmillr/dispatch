import XCTest

/// The Commits mode driven as a user does, on the Spaces sample's repository (`CommitsFixture`): the log, a commit, its
/// file's diff and source, back to the log, the uncommitted row opened as a commit is (its files, a file's diff and
/// source; `WorkingTreeSample`), and the search.
@MainActor
final class CommitsUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-DispatchTabsSample", "YES", "-DispatchTabsShow", "tab:herdr:app:1", "-DispatchTabsSegment", "files",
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
        tap(row(app, "Sidebar theme toggle and unread rows"))
        XCTAssertTrue(app.staticTexts["c81a2f4"].waitForExistence(timeout: 5), "the short hash titles the commit")
        XCTAssertTrue(app.buttons["Branch dark-mode, checked out"].exists || app.staticTexts["Branch dark-mode, checked out"].exists)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'src/components/Sidebar.tsx'")).firstMatch)
        XCTAssertTrue(app.staticTexts["Sidebar.tsx"].waitForExistence(timeout: 5))
        let hunk = app.staticTexts["@@ -1,20 +1,28 @@"]
        XCTAssertTrue(hunk.waitForExistence(timeout: 5), "the diff from its hunk")
        tap(app.buttons["Source"])
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: hunk)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Line 1,'")).firstMatch.exists,
                      "the whole file, numbered")
        tap(app.buttons["Back to c81a2f4"])
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Parent'")).firstMatch)
        XCTAssertTrue(app.staticTexts["7d04e9b"].waitForExistence(timeout: 5), "a parent opens its commit")
        tap(app.buttons["Back to Commits"])
        tap(app.buttons["Back to Commits"])
        XCTAssertTrue(row(app, "Initial Vite scaffold").waitForExistence(timeout: 5))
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

    /// The first row opens the working tree's changes as a commit opens: "Uncommitted changes" with the branch, the
    /// files under their areas, a file's diff and its source, and back.
    func testUncommittedOpensLikeACommit() {
        let app = launch()
        tap(app.buttons["commits-uncommitted"])
        XCTAssertTrue(app.staticTexts["8 files · +190 −18"].waitForExistence(timeout: 5), "the files and their counts head it")
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Uncommitted changes'")).firstMatch.exists,
                      "titled as the changes")
        XCTAssertTrue(app.buttons["uncommitted-file-src/theme.ts"].exists, "a staged file")
        XCTAssertTrue(app.buttons["uncommitted-file-docs/theming.md"].exists, "an untracked file")
        XCTAssertFalse(app.buttons["Create review"].exists, "Review is gone")
        tap(app.buttons["uncommitted-file-src/components/Sidebar.tsx"])
        XCTAssertTrue(app.staticTexts["Sidebar.tsx"].waitForExistence(timeout: 5))
        let hunk = app.staticTexts["@@ -1,6 +1,9 @@"]
        XCTAssertTrue(hunk.waitForExistence(timeout: 5), "the diff from its hunk")
        tap(app.buttons["Source"])
        expectation(for: NSPredicate(format: "exists == false"), evaluatedWith: hunk)
        waitForExpectations(timeout: 5)
        XCTAssertTrue(app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Line 1,'")).firstMatch.exists,
                      "the working tree's file, numbered")
        tap(app.buttons["Back to Uncommitted"])
        tap(app.buttons["Back to Commits"])
        XCTAssertTrue(app.buttons["commits-uncommitted"].waitForExistence(timeout: 5))
    }
}
