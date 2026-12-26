import UIKit
import XCTest

/// The Spaces redesign (P1–P3, W0) on the mockup's sample (`-DispatchSpacesMockup`): the filter chips, the OFFLINE
/// group folding and its held menu, the Detached list, the space screen's menu, swipe, held New tab and Edit, and
/// a tab's menu from its host disc (X9b). `testFidelity` writes each mockup state, light and dark, to
/// `build/mockup-review/<ID>-<scheme>.png` (`TEST_RUNNER_DISPATCH_MOCKUP_DIR` names another folder).
@MainActor
final class SpacesUITests: XCTestCase {
    struct Screen {
        let id: String
        var arguments: [String] = []
        var then: (@MainActor (XCUIApplication) -> Void)? = nil
    }

    static let sample = ["-DispatchTabsSample", "YES", "-DispatchSpacesMockup", "P1"]

    override func setUp() {
        continueAfterFailure = false
    }

    private func launch(_ arguments: [String], scheme: String = "dark") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = arguments + ["-appearance", scheme]
        app.launch()
        Thread.sleep(forTimeInterval: 2)
        return app
    }

    /// A screenshot attached to the result, and written to `DISPATCH_UI_SHOTS` when set (for review).
    private func shot(_ name: String) {
        let screenshot = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = name
        add(attachment)
        if let folder = ProcessInfo.processInfo.environment["DISPATCH_UI_SHOTS"] {
            try? FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
            try? screenshot.pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent(name + ".png"))
        }
    }

    private func wait(_ element: XCUIElement, _ message: String = "", file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(element.waitForExistence(timeout: 5), "\(message) \(element)", file: file, line: line)
    }

    private static func row(_ app: XCUIApplication, _ identifier: String, _ label: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier == %@ AND label == %@", identifier, label)).firstMatch
    }

    /// A short, slow drag to the left that shows a row's swipe actions: `swipeLeft` goes far and fast enough to be a full
    /// swipe, which closes a tab.
    private static func revealSwipe(_ row: XCUIElement) {
        row.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: row.coordinate(withNormalizedOffset: CGVector(dx: 0.55, dy: 0.5)),
                   withVelocity: .slow, thenHoldForDuration: 0.1)
    }

    /// P5: the chips under the title show the other section in place: the title and the chips stay where they are, no tab
    /// bar, and a section keeps its scroll position. Agents' filter is in its Group menu.
    func testSectionChips() {
        let app = XCUIApplication()
        app.launchEnvironment = ["DISPATCH_MOBILE_DEMO": "1"]
        app.launchArguments = ["-appearance", "dark"]
        app.launch()
        let chips = app.descendants(matching: .any)["sections"]
        let spaces = chips.buttons["Spaces"], agents = chips.buttons["Agents"]
        XCTAssertTrue(spaces.waitForExistence(timeout: 15), "the chips")
        XCTAssertTrue(app.staticTexts["Dispatch"].exists, "the title")
        XCTAssertFalse(app.tabBars.firstMatch.isHittable, "no tab bar")
        XCTAssertTrue(spaces.isSelected)
        XCTAssertFalse(agents.isSelected)
        XCTAssertFalse(app.descendants(matching: .any)["agents-group"].exists, "Agents' menu only in Agents")
        let frame = agents.frame
        shot("sections-spaces")
        agents.tap()
        let row = app.buttons.matching(identifier: "agents-row").firstMatch
        wait(row, "Agents' rows")
        XCTAssertTrue(agents.isSelected)
        XCTAssertEqual(agents.frame, frame, "the chips stay")
        XCTAssertTrue(app.staticTexts["Dispatch"].exists, "the same title")
        shot("sections-agents")
        let rows = app.buttons.matching(identifier: "agents-row").count
        let menu = app.descendants(matching: .any)["agents-group"].firstMatch
        menu.tap()
        wait(app.buttons["Needs you"], "the filter in the menu")
        XCTAssertTrue(app.buttons["Unread"].exists)
        shot("sections-agents-menu")
        app.buttons["Needs you"].tap()
        XCTAssertTrue(eventually { app.buttons.matching(identifier: "agents-row").count < rows }, "only what waits")
        XCTAssertEqual(menu.value as? String, "Needs you, Status")
        shot("sections-agents-filtered")
        // Back to the default: the filter is kept for the next launch.
        menu.tap()
        wait(app.buttons["All"])
        app.buttons["All"].tap()
        XCTAssertTrue(eventually { app.buttons.matching(identifier: "agents-row").count == rows }, "every row again")
        // Pinned: the list scrolls under the chips.
        app.swipeUp()
        XCTAssertTrue(agents.isHittable, "the chips stay while the list scrolls")
        shot("sections-agents-scrolled")
        spaces.tap()
        XCTAssertTrue(eventually { spaces.isSelected })
        XCTAssertTrue(row.waitForNonExistence(timeout: 3), "Spaces again")
        // With hosts that refresh (the sample's do not): Edit made the list anew and the title went blank.
        app.buttons["Edit"].firstMatch.tap()
        wait(app.buttons["Settings"], "Settings by name")
        XCTAssertTrue(app.staticTexts["Dispatch"].waitForExistence(timeout: 2), "the title in Edit")
        XCTAssertFalse(chips.exists, "no chips in Edit")
        shot("sections-edit")
        app.buttons["Done"].firstMatch.tap()
        XCTAssertTrue(spaces.waitForExistence(timeout: 3), "the chips again")
        Thread.sleep(forTimeInterval: 1)
        XCTAssertTrue(app.staticTexts["Dispatch"].exists, "the title after Edit")
    }

    /// The chips stay pinned while a list longer than the screen scrolls, at a large text size, which they fit at; back
    /// from the other section, the list is where it was.
    func testSectionChipsStayPinnedAtALargeTextSize() {
        let app = XCUIApplication()
        app.launchEnvironment = ["DISPATCH_MOBILE_DEMO": "1"]
        app.launchArguments = ["-appearance", "dark", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXL"]
        app.launch()
        let agents = app.descendants(matching: .any)["sections"].buttons["Agents"]
        XCTAssertTrue(agents.waitForExistence(timeout: 15), "the chips")
        XCTAssertLessThanOrEqual(agents.frame.maxX, app.windows.firstMatch.frame.maxX, "they fit")
        agents.tap()
        let row = app.buttons.matching(identifier: "agents-row").firstMatch
        wait(row, "Agents' rows")
        shot("sections-large")
        let title = app.staticTexts["root-title"].frame, chip = agents.frame
        app.swipeUp()
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(app.staticTexts["root-title"].frame, title, "the title stays where it is, as the chips")
        XCTAssertEqual(agents.frame, chip)
        shot("sections-large-scrolled")
        // Tapped where they are drawn: over a scrolled row `isHittable` answers for the row under the bar.
        func tap(_ chip: XCUIElement) {
            let frame = chip.frame
            app.windows.firstMatch.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY)).tap()
        }
        XCTAssertLessThan(row.frame.minY, agents.frame.maxY, "the first row went under them")
        XCTAssertGreaterThan(agents.frame.minY, 0)
        let spaces = app.descendants(matching: .any)["sections"].buttons["Spaces"]
        tap(spaces)
        XCTAssertTrue(row.waitForNonExistence(timeout: 3), "Spaces")
        XCTAssertTrue(spaces.isSelected)
        shot("sections-large-spaces")
        tap(agents)
        wait(row, "Agents again")
        XCTAssertLessThan(row.frame.minY, agents.frame.maxY, "where it was scrolled to")
        shot("sections-large-back")
    }

    /// W0, W0b: tapping the OFFLINE header folds the group to its header and unfolds it; held, it offers "Show
    /// offline hosts", which hides the group (the sample keeps neither across launches; `TabsSpacesTreeTests` checks
    /// that the app does).
    func testOfflineGroup() {
        let app = launch(Self.sample)
        let header = app.descendants(matching: .any)["spaces-offline"]
        wait(header)
        let ai = app.buttons["ai stats"]
        wait(ai, "the offline host's disc")
        header.tap()
        XCTAssertTrue(ai.waitForNonExistence(timeout: 3), "folded")
        header.tap()
        wait(ai, "unfolded")
        header.press(forDuration: 1.2)
        let toggle = app.switches["Show offline hosts"].exists ? app.switches["Show offline hosts"] : app.buttons["Show offline hosts"]
        wait(toggle, "the held menu")
        toggle.tap()
        XCTAssertTrue(header.waitForNonExistence(timeout: 3), "hidden")
    }

    /// P1's Detached row opens the host's detached list with Restore and Restore all.
    func testDetachedList() {
        let app = launch(Self.sample)
        let detached = app.buttons["Detached on mba2"]
        wait(detached)
        XCTAssertEqual(detached.value as? String, "2")
        detached.tap()
        wait(app.buttons["Restore playwright"])
        XCTAssertTrue(app.buttons["Restore storybook"].exists)
        XCTAssertTrue(app.buttons["Restore all"].exists)
    }

    /// Files' sort is its own button beside "…": Name, Date or Size, then which way; "…" keeps the rest. A file's "…"
    /// has no Attach to chat.
    func testFilesSortMenu() {
        let app = launch(Self.sample + ["-DispatchTabsShow", "tab:tmux:app:1", "-DispatchTabsSegment", "files"])
        let sort = app.descendants(matching: .any)["files-sort"].firstMatch
        wait(sort, "the sort button")
        XCTAssertLessThan(sort.frame.maxX, app.buttons["More"].frame.minX, "beside More")
        XCTAssertEqual(sort.value as? String, "Name, A to Z")
        sort.tap()
        wait(app.buttons["Z to A"], "the way")
        XCTAssertTrue(app.buttons["Date"].exists)
        XCTAssertTrue(app.buttons["Size"].exists)
        shot("files-sort-menu")
        app.buttons["Z to A"].tap()
        XCTAssertTrue(eventually { sort.value as? String == "Name, Z to A" }, "the other way")
        sort.tap()
        wait(app.buttons["Date"])
        app.buttons["Date"].tap()
        XCTAssertTrue(eventually { sort.value as? String == "Date, Newest first" }, "a sort starts at its usual way")
        app.buttons["More"].tap()
        wait(app.buttons["Refresh"], "More's menu")
        XCTAssertFalse(app.buttons["Size"].exists, "the sort is its own button")
    }

    private func eventually(_ timeout: TimeInterval = 3, _ condition: () -> Bool) -> Bool {
        let end = Date().addingTimeInterval(timeout)
        while Date() < end {
            if condition() { return true }
            Thread.sleep(forTimeInterval: 0.1)
        }
        return condition()
    }

    /// An Agents row's trailing swipe offers Close and Mute, and a full swipe closes (never mutes); held, its
    /// menu starts with Open.
    func testAgentsRowsSwipeToClose() {
        let app = XCUIApplication()
        app.launchEnvironment = ["DISPATCH_MOBILE_DEMO": "1"]
        app.launch()
        let tab = app.buttons["Agents"]
        XCTAssertTrue(tab.waitForExistence(timeout: 15))
        tab.tap()
        let row = app.buttons.matching(identifier: "agents-row").firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 15), "an agent's row")
        let label = row.label
        XCTAssertEqual(app.buttons["new"].label, "New chat")
        shot("agents-root")
        row.press(forDuration: 1.2)
        wait(app.buttons["Open"], "the held menu's Open")
        XCTAssertFalse(app.buttons["Open Terminal"].exists)
        shot("agents-row-menu")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        Thread.sleep(forTimeInterval: 0.5)
        Self.revealSwipe(row)
        wait(app.buttons["Close"], "the swipe's Close")
        XCTAssertTrue(app.buttons["Mute"].exists || app.buttons["Unmute"].exists)
        shot("agents-swipe")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        Thread.sleep(forTimeInterval: 0.5)
        let rows = app.buttons.matching(identifier: "agents-row").count
        row.swipeLeft(velocity: .fast)
        Thread.sleep(forTimeInterval: 1)
        shot("agents-full-swipe")
        // Closed: the row went, or the question or a refusal came (the demo's hosts answer no close).
        let asked = app.alerts.firstMatch.exists
        XCTAssertTrue(asked || app.buttons.matching(identifier: "agents-row").count < rows,
                      "a full swipe closes \(label)")
        XCTAssertFalse(app.buttons["Unmute"].exists && !asked, "not muted")
    }

    /// M1e: a host's header folds from anywhere but its disc; a space row's long press offers Rename… (its dialog);
    /// the title's Edit makes the spaces' names fields, each with a delete that asks first, and a drag's order stays after Done.
    func testSpacesEdit() {
        let app = launch(Self.sample)
        let first = Self.row(app, "space-row", "app"), second = Self.row(app, "space-row", "e2e")
        wait(first)
        XCTAssertLessThan(first.frame.minY, second.frame.minY, "the sample's order")
        // The host's header folds from the room between its name and its disc, not only from the name.
        let header = app.buttons["mba2"].firstMatch
        header.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        XCTAssertTrue(first.waitForNonExistence(timeout: 3), "folded")
        header.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)).tap()
        wait(first, "unfolded")
        // The bar: Edit's pencil leading, "+" (New space) trailing.
        let new = app.buttons["new"]
        wait(new, "New at the top right")
        XCTAssertEqual(new.label, "New space")
        XCTAssertLessThan(app.buttons["Edit"].firstMatch.frame.maxX, app.windows.firstMatch.frame.midX, "Edit leading")
        XCTAssertGreaterThan(new.frame.minX, app.windows.firstMatch.frame.midX, "New trailing")
        XCTAssertLessThan(new.frame.maxY, first.frame.minY, "in the bar")
        shot("spaces-root")
        first.press(forDuration: 1.2)
        wait(app.buttons["Rename…"], "the row's Rename…")
        shot("spaces-row-menu")
        app.buttons["Rename…"].tap()
        let rename = app.alerts["Rename space"]
        wait(rename, "the rename dialog")
        XCTAssertEqual(rename.textFields.firstMatch.value as? String, "app", "starts from the space's name")
        shot("spaces-rename")
        rename.buttons["Cancel"].tap()
        XCTAssertTrue(rename.waitForNonExistence(timeout: 3))
        app.buttons["Edit"].firstMatch.tap()
        wait(app.textFields["Rename app"], "the space's name field")
        XCTAssertFalse(new.exists, "no New in Edit")
        // Done in Edit's place, Settings in New's, no chips; Add host over the hosts.
        XCTAssertLessThan(app.buttons["Done"].frame.maxX, app.windows.firstMatch.frame.midX, "Done where Edit was")
        XCTAssertGreaterThan(app.buttons["Settings"].frame.minX, app.windows.firstMatch.frame.midX, "Settings where New was")
        XCTAssertFalse(app.descendants(matching: .any)["sections"].exists, "no chips in Edit")
        XCTAssertLessThan(app.buttons["Settings"].frame.maxY, app.buttons["Add host"].frame.minY, "in the bar")
        XCTAssertLessThan(app.buttons["Add host"].frame.maxY, app.textFields["Rename app"].frame.minY, "over the spaces")
        shot("spaces-edit")
        // The delete control (the red minus before the name) asks as Terminate… does; Cancel leaves every row.
        app.buttons["Delete app"].tap()
        let terminate = app.alerts.firstMatch
        wait(terminate, "Terminate's question")
        XCTAssertTrue(terminate.label.contains("app"), terminate.label)
        terminate.buttons["Cancel"].tap()
        XCTAssertTrue(terminate.waitForNonExistence(timeout: 3))
        Thread.sleep(forTimeInterval: 0.5)
        shot("spaces-edit-cancelled")
        XCTAssertTrue(app.textFields["Rename e2e"].exists, "Cancel leaves every row")
        let handle = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'app'")).firstMatch
        let below = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'e2e'")).firstMatch
        wait(handle, "app's handle")
        handle.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.6, thenDragTo: below.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 1.6)),
                     withVelocity: .slow, thenHoldForDuration: 0.6)
        Thread.sleep(forTimeInterval: 1)
        shot("spaces-edit-dragged")
        // Dropped past the host's last space, in the gap before the next host's: it goes last, not back.
        XCTAssertGreaterThan(app.textFields["Rename app"].frame.minY, app.textFields["Rename e2e"].frame.minY, "moved in Edit")
        // A host's header is a handle too: mba2 dropped under studio's spaces goes after studio, its spaces with it.
        let host = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'mba2'")).firstMatch
        let billing = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'billing'")).firstMatch
        wait(host, "mba2's handle")
        host.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.6,
            thenDragTo: billing.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8)), withVelocity: .slow, thenHoldForDuration: 0.6)
        Thread.sleep(forTimeInterval: 1)
        shot("spaces-edit-host-dragged")
        XCTAssertGreaterThan(app.buttons["mba2 details"].frame.minY, app.buttons["studio details"].frame.minY, "mba2 after studio")
        XCTAssertGreaterThan(app.textFields["Rename e2e"].frame.minY, app.buttons["mba2 details"].frame.minY, "its spaces with it")
        // Back, so the rest of the test finds mba2 first.
        let back = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'mba2'")).firstMatch
        let studio = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Reorder' AND label CONTAINS 'studio'")).firstMatch
        back.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.6,
            thenDragTo: studio.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)), withVelocity: .slow, thenHoldForDuration: 0.6)
        Thread.sleep(forTimeInterval: 1)
        XCTAssertLessThan(app.buttons["mba2 details"].frame.minY, app.buttons["studio details"].frame.minY, "mba2 first again")
        app.buttons["Done"].tap()
        wait(first)
        Thread.sleep(forTimeInterval: 1)
        shot("spaces-edit-done")
        XCTAssertGreaterThan(first.frame.minY, second.frame.minY, "the order stays after Done")
    }

    /// P2: the space's menu behind its title capsule (P2c), the sort menu, a row's swipe (P2b) and Move to, New tab held
    /// (P2e), New chat, and Edit (P2d) with its name fields.
    func testSpaceScreen() {
        let app = launch(Self.sample + ["-DispatchTabsShow", "space:tmux:app"])
        let zsh = Self.row(app, "space-tab", "zsh")
        wait(zsh)
        // New chat's tap lists the agents, and starts none.
        app.buttons["space-new-chat"].tap()
        for agent in ["Claude", "Codex", "Pi"] {
            wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", agent)).firstMatch, "New chat's \(agent)")
        }
        XCTAssertFalse(app.alerts.firstMatch.exists, "no agent started")
        shot("space-new-chat-menu")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        Thread.sleep(forTimeInterval: 0.5)
        app.buttons["space-sort"].tap()
        wait(app.buttons["Manual"], "the sort menu")
        XCTAssertTrue(app.buttons["By time"].exists)
        app.buttons["Manual"].tap()
        XCTAssertEqual(app.buttons["space-sort"].value as? String, "Manual")
        // Back to the default: the choice is the device's, kept for the next launch.
        app.buttons["space-sort"].tap()
        wait(app.buttons["By time"])
        app.buttons["By time"].tap()
        zsh.press(forDuration: 1.2)
        wait(app.buttons["Move to"], "the row's Move to")
        // Rename…, Move to under it, then Detach and Close Tab.
        XCTAssertFalse(app.buttons["Edit"].exists, "Edit is the sort menu's")
        XCTAssertLessThan(app.buttons["Rename…"].frame.minY, app.buttons["Move to"].frame.minY)
        XCTAssertLessThan(app.buttons["Move to"].frame.minY, app.buttons["Detach"].frame.minY)
        XCTAssertLessThan(app.buttons["Detach"].frame.minY, app.buttons["Close Tab"].frame.minY)
        shot("space-row-menu")
        app.buttons["Move to"].tap()
        wait(app.buttons["e2e"], "the host's other spaces")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.08)).tap()
        Thread.sleep(forTimeInterval: 0.5)
        zsh.press(forDuration: 1.2)
        wait(app.buttons["Rename…"], "the row's Rename…")
        app.buttons["Rename…"].tap()
        let rename = app.alerts["Rename tab"]
        wait(rename, "the rename dialog")
        XCTAssertEqual(rename.textFields.firstMatch.value as? String, "zsh", "starts from the tab's title")
        shot("space-tab-rename")
        rename.buttons["Cancel"].tap()
        XCTAssertTrue(rename.waitForNonExistence(timeout: 3))
        app.descendants(matching: .any)["space-menu"].firstMatch.tap()
        wait(app.buttons["Rename…"])
        // Headed by the space and its host; Stats (the host's) under Rename….
        XCTAssertTrue(app.staticTexts["app · mba2"].exists, "the menu's first line")
        XCTAssertLessThan(app.buttons["Rename…"].frame.minY, app.buttons["Stats"].frame.minY, "Stats under Rename…")
        shot("space-header-menu")
        XCTAssertFalse(app.buttons["Edit"].exists, "Edit is the sort menu's")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Detach'")).firstMatch.exists)
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Terminate…'")).firstMatch.exists)
        app.buttons["Rename…"].tap()
        wait(app.alerts["Rename space"], "the space's rename dialog")
        shot("space-header-rename")
        app.alerts["Rename space"].buttons["Cancel"].tap()
        XCTAssertTrue(app.alerts["Rename space"].waitForNonExistence(timeout: 3))
        app.buttons["space-sort"].tap()
        wait(app.buttons["Edit tabs"], "Edit in the sort menu")
        shot("space-sort-menu")
        app.buttons["Edit tabs"].tap()
        wait(app.buttons["Done"], "edit mode")
        XCTAssertTrue(app.textFields["space-name-field"].exists, "the space's name field")
        XCTAssertTrue(app.textFields["Rename zsh"].exists, "each tab's name field")
        XCTAssertFalse(app.buttons["space-new-tab"].exists, "no New tab while editing")
        app.buttons["Done"].tap()
        wait(app.buttons["space-new-tab"])
        Self.revealSwipe(zsh)
        wait(app.buttons["Close"], "the swipe's Close")
        XCTAssertFalse(app.buttons["Detach"].exists, "Detach is the tab menu's")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.7)).tap()
        Thread.sleep(forTimeInterval: 0.5)
        app.buttons["space-new-tab"].press(forDuration: 1.2)
        wait(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'shell'")).firstMatch, "the held menu")
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Claude'")).firstMatch.exists,
                       "the agents are New chat's")
        shot("space-new-tab-menu")
        XCTAssertTrue(app.buttons["In another space…"].exists)
    }

    /// B7: a tab's title capsule is its menu: the conversation's items on Chat, the tab's (Rename… opens the rename
    /// dialog), the host's Stats. No space switcher on the phone: Back returns to the space.
    func testTabMenu() {
        let app = launch(Self.sample + ["-DispatchTabsShow", "tab:tmux:app:1"])
        let disc = app.descendants(matching: .any).matching(identifier: "tab-title-capsule").firstMatch
        wait(disc)
        XCTAssertFalse(app.buttons["space-switcher"].exists, "no switcher on a phone's tab")
        disc.tap()
        wait(app.buttons["Search"], "the conversation's items")
        XCTAssertTrue(app.buttons["Side conversation"].exists)
        XCTAssertFalse(app.buttons["Side conversation with changes"].exists, "a side conversation with changes is /side's")
        shot("tab-header-menu")
        // The side conversation, Search, then Stats; Rename…, Move to, then Close Tab; Detach is the rows'.
        XCTAssertLessThan(app.buttons["Search"].frame.minY, app.buttons["Stats"].frame.minY)
        XCTAssertLessThan(app.buttons["Side conversation"].frame.minY, app.buttons["Search"].frame.minY)
        XCTAssertLessThan(app.buttons["Rename…"].frame.minY, app.buttons["Move to"].frame.minY)
        XCTAssertLessThan(app.buttons["Move to"].frame.minY, app.buttons["Close Tab"].frame.minY)
        XCTAssertFalse(app.buttons["Conversation Mode"].exists, "conversation mode is the composer's")
        XCTAssertFalse(app.buttons["Detach"].exists, "Detach is the rows'")
        XCTAssertFalse(app.buttons["Terminate…"].exists, "Close Tab asks while work runs")
        XCTAssertTrue(app.buttons["Stats"].exists)
        app.buttons["Rename…"].tap()
        wait(app.alerts["Rename tab"], "the rename dialog")
        app.alerts["Rename tab"].buttons["Cancel"].tap()
        XCTAssertTrue(app.alerts["Rename tab"].waitForNonExistence(timeout: 3))
        app.buttons["tab-mode-button"].tap()
        wait(app.buttons["Terminal"], "the mode menu")
        app.buttons["Terminal"].tap()
        disc.tap()
        wait(app.buttons["Rename…"], "Terminal's menu")
        XCTAssertFalse(app.buttons["Search"].exists, "the conversation's items only on Chat")
    }

    // MARK: Fidelity

    static let screens: [Screen] = [
        Screen(id: "P1", arguments: sample),
        Screen(id: "W0", arguments: ["-DispatchTabsSample", "YES", "-DispatchSpacesMockup", "W0", "-DispatchTabsCollapse", "studio"]),
        Screen(id: "W0b", arguments: ["-DispatchTabsSample", "YES", "-DispatchSpacesMockup", "W0", "-DispatchTabsCollapse", "studio",
                                      "-DispatchTabsOfflineFolded", "YES"]),
        Screen(id: "W0c", arguments: ["-DispatchTabsSample", "YES", "-DispatchSpacesMockup", "W0", "-DispatchTabsCollapse", "studio"],
               then: { app in app.descendants(matching: .any)["spaces-offline"].press(forDuration: 1.2) }),
        Screen(id: "P2", arguments: sample + ["-DispatchTabsShow", "space:tmux:app"]),
        Screen(id: "P2b", arguments: sample + ["-DispatchTabsShow", "space:tmux:app"], then: { app in
            revealSwipe(row(app, "space-tab", "zsh"))
        }),
        Screen(id: "P2c", arguments: sample + ["-DispatchTabsShow", "space:tmux:app"], then: { app in
            app.descendants(matching: .any)["space-menu"].firstMatch.tap()
        }),
        Screen(id: "P2d", arguments: sample + ["-DispatchTabsShow", "space-edit:tmux:app"]),
        Screen(id: "P2e", arguments: sample + ["-DispatchTabsShow", "space:tmux:app"], then: { app in
            app.buttons["space-new-tab"].press(forDuration: 1.2)
        }),
        Screen(id: "X9b", arguments: sample + ["-DispatchTabsShow", "tab:tmux:app:1"]),
        Screen(id: "X9b-menu", arguments: sample + ["-DispatchTabsShow", "tab:tmux:app:1"], then: { app in
            app.descendants(matching: .any).matching(identifier: "tab-title-capsule").firstMatch.tap()
        }),
    ]

    static var output: URL {
        if let folder = ProcessInfo.processInfo.environment["DISPATCH_MOCKUP_DIR"] { return URL(fileURLWithPath: folder) }
        return URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("build/mockup-review")
    }

    /// Every Spaces mockup state in dark and light, written beside the other streams' pairs and attached with the
    /// mockup's render (`FidelityUITests.pair`). `TEST_RUNNER_DISPATCH_FIDELITY_SCREENS=P2b,W0c` limits a run.
    func testFidelity() throws {
        continueAfterFailure = true
        let limit = ProcessInfo.processInfo.environment["DISPATCH_FIDELITY_SCREENS"].map { Set($0.split(separator: ",").map(String.init)) }
        try? FileManager.default.createDirectory(at: Self.output, withIntermediateDirectories: true)
        for screen in Self.screens where limit?.contains(screen.id) ?? true {
            for scheme in ["dark", "light"] {
                let app = launch(screen.arguments, scheme: scheme)
                Thread.sleep(forTimeInterval: 1)
                screen.then?(app)
                Thread.sleep(forTimeInterval: 1.5)
                let shot = XCUIScreen.main.screenshot()
                try shot.pngRepresentation.write(to: Self.output.appendingPathComponent("\(screen.id)-\(scheme).png"))
                let attachment = XCTAttachment(screenshot: shot)
                attachment.name = "\(screen.id)-\(scheme)-app"
                attachment.lifetime = .keepAlways
                add(attachment)
                if let mockup = FidelityUITests.shot(screen.id, scheme: scheme) {
                    let pair = XCTAttachment(data: FidelityUITests.pair(mockup: mockup, app: shot.image, whole: true).pngData() ?? Data(),
                                             uniformTypeIdentifier: "public.png")
                    pair.name = "\(screen.id)-\(scheme)"
                    pair.lifetime = .keepAlways
                    add(pair)
                }
                app.terminate()
            }
        }
    }
}
