import XCTest

/// The shell on an iPad (`MobileSplit`): the split in both orientations, the stack in iPadOS's narrow windows (a half
/// upright, Slide Over) through the system's own window controls, live resizing across the split's threshold, and the
/// sheets over the split. Screenshots are attached to the result bundle and, when `DISPATCH_UI_SHOTS` names a folder
/// (`TEST_RUNNER_DISPATCH_UI_SHOTS` through xcodebuild), written there. Needs an iPad simulator with iPadOS's windowed
/// apps (the default on iOS 27); skips on an iPhone.
@MainActor
final class IPadLayoutUITests: XCTestCase {
    private var app: XCUIApplication!
    private let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")

    override func setUpWithError() throws {
        continueAfterFailure = false
        guard UIDevice.current.userInterfaceIdiom == .pad else { throw XCTSkip("iPad only") }
        XCUIDevice.shared.orientation = .portrait
    }

    /// The sample hosts with a chat tab open (in the split, the detail column).
    private func launch(_ arguments: [String] = ["-DispatchTabsShow", "tab:tmux:app:1"], hardwareKeyboard: Bool = false) {
        app = XCUIApplication()
        app.launchArguments = ["-DispatchTabsSample", "YES", "-appearance", "dark", "-DispatchHardwareKeyboard",
                               hardwareKeyboard ? "YES" : "NO"] + arguments
        app.launchEnvironment["DISPATCH_MOBILE_STORE"] = "memory"
        app.launch()
        // The window's size and place outlive the app: every case starts full screen and leaves it so, upright.
        arrange("Fill")
        addTeardownBlock { @MainActor [self] in
            // Waits for the turn: mid-turn the window's size is not the screen's, and a full window reads as a small one.
            if XCUIDevice.shared.orientation != .portrait { rotate(.portrait) }
            if app.state == .runningForeground { arrange("Fill") }
        }
        // A launch that opens a tab waits for it (the strip's mode button, or the stack's).
        if arguments.contains(where: { $0.hasPrefix("tab:") }) {
            let tab = app.descendants(matching: .any)
                .matching(NSPredicate(format: "identifier == %@", "tab-mode-button")).firstMatch
            XCTAssertTrue(tab.waitForExistence(timeout: 10))
        }
    }

    private var window: CGRect { app.windows.firstMatch.frame }

    /// The strip's pills (`PadTabPills`: a scroll view when they do not fit).
    private var tabs: XCUIElement { app.descendants(matching: .any)["pad-tabs"] }

    /// The window fills the screen, either way up.
    private var full: Bool {
        let screen = springboard.windows.firstMatch.frame.size
        return window.size == screen || window.size == CGSize(width: screen.height, height: screen.width)
    }

    /// Turns the iPad; a full window stays full: iPadOS now and then brought back a half an earlier case had left that
    /// way up.
    private func rotate(_ orientation: UIDeviceOrientation) {
        let filled = app.state == .runningForeground && full
        XCUIDevice.shared.orientation = orientation
        sleep(2)
        if filled, !full { arrange("Fill") }
    }

    /// iPadOS's window controls: hold Zoom, then a Move & Resize or Fill & Arrange entry ("Fill", "Left", "Top",
    /// "Enter Slide Over"). A full-screen window shows its controls only once it is a window, so it shrinks first.
    private func arrange(_ entry: String) {
        let full = full
        if entry == "Fill", full { return }
        if full { drag(by: CGVector(dx: -150, dy: -150)) }
        let controls = springboard.descendants(matching: .any)["window-controls:\(MobileUITests.targetBundleIdentifier)"].firstMatch
        XCTAssertTrue(controls.waitForExistence(timeout: 5), "window controls")
        controls.tap()
        let zoom = springboard.buttons["Zoom-button"].firstMatch
        XCTAssertTrue(zoom.waitForExistence(timeout: 5), "Zoom")
        zoom.press(forDuration: 1.2)
        let item = springboard.buttons[entry].firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5), entry)
        item.tap()
        sleep(2)
        // A half offers the Home screen for a second app, the window peeking in from its side (iPadOS 27.2): a tap on
        // it leaves it alone in its half.
        let peek = window
        if peek.minX < -10 {
            springboard.windows.firstMatch.coordinate(withNormalizedOffset: .zero)
                .withOffset(CGVector(dx: peek.maxX / 2, dy: peek.midY)).tap()
            sleep(2)
            XCTAssertGreaterThan(window.minX, -10, "\(entry): the window back from the side")
        }
    }

    /// Drags the window's resize grabber (its bottom right corner) by `offset`, in the app's coordinates: SpringBoard
    /// reports its elements upright whatever the orientation.
    private func drag(by offset: CGVector, duration: TimeInterval = 0.5) {
        let corner = app.windows.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 1, dy: 1)).withOffset(CGVector(dx: -6, dy: -6))
        corner.press(forDuration: duration, thenDragTo: corner.withOffset(offset))
        sleep(1)
    }

    private let backPill = NSPredicate(format: "label BEGINSWITH 'Back'")

    /// The split: the sidebar (the tree alone, no tab bar) across the system's sidebar width from the window's leading
    /// edge, its New space footer across it; the tab's strip beside it with no back pill. Edit stays in the sidebar's
    /// bar beside the window controls, not in an overflow menu.
    private func assertSplit(sidebar: CGFloat, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(app.buttons["Edit"].waitForExistence(timeout: 5), "Edit in the sidebar's bar", file: file, line: line)
        XCTAssertLessThan(app.buttons["Edit"].frame.maxX - window.minX, sidebar, file: file, line: line)
        XCTAssertFalse(app.tabBars.firstMatch.exists, "no tab bar", file: file, line: line)
        let footer = app.buttons["New space"].firstMatch
        XCTAssertTrue(footer.waitForExistence(timeout: 5), "the sidebar's footer", file: file, line: line)
        XCTAssertEqual(footer.frame.midX - window.minX, sidebar / 2, accuracy: 2, "\(footer.frame) in \(window)", file: file, line: line)
        XCTAssertLessThanOrEqual(footer.frame.maxX - window.minX, sidebar, "\(footer.frame) in \(window)", file: file, line: line)
        let strip = app.otherElements["pad-strip"]
        XCTAssertTrue(strip.exists, "the tab's strip beside it", file: file, line: line)
        // Its content starts after the strip's 16-point margin.
        XCTAssertEqual(strip.frame.minX - window.minX, sidebar + 0.5 + 16, accuracy: 1, "\(strip.frame) in \(window)", file: file, line: line)
        XCTAssertFalse(app.buttons.matching(backPill).firstMatch.exists, "no back pill beside the sidebar", file: file, line: line)
    }

    /// The stack: the tab on top with its back pill, the phone's header and mode button, nothing beside it.
    private func assertStackedTab(file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(app.buttons.matching(backPill).firstMatch.waitForExistence(timeout: 5), "the back pill", file: file, line: line)
        XCTAssertFalse(app.otherElements["pad-strip"].exists, "no strip", file: file, line: line)
        XCTAssertTrue(app.buttons["tab-mode-button"].exists, "the phone's mode button", file: file, line: line)
    }

    private func shot(_ name: String) {
        let screenshot = XCUIScreen.main.screenshot()
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        if let folder = ProcessInfo.processInfo.environment["DISPATCH_UI_SHOTS"] {
            let model = UIDevice.current.name.replacingOccurrences(of: " ", with: "-")
            try? screenshot.pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(model)-\(name).png"))
        }
    }

    /// Full screen either way up: the system's sidebar width beside the tab; a space's row opens its tab in place (the
    /// strip its tabs), the sidebar stays and marks it.
    func testTheSplitInBothOrientations() {
        launch()
        let portrait = window.width
        assertSplit(sidebar: Self.sidebar(portrait))
        shot("split-portrait")
        rotate(.landscapeLeft)
        assertSplit(sidebar: Self.sidebar(window.width))
        shot("split-landscape")
        let row = app.buttons["docs"].firstMatch
        XCTAssertTrue(row.exists)
        row.tap()
        sleep(1)
        assertSplit(sidebar: Self.sidebar(window.width))
        XCTAssertTrue(row.isSelected, "the sidebar marks the space")
        XCTAssertTrue(tabs.buttons["claude"].exists, "its tabs in the strip")
        shot("split-landscape-docs")
        rotate(.portrait)
        assertSplit(sidebar: Self.sidebar(portrait))
    }

    /// Launched upright and turned on its side (and back), with the terminal focused and the software keyboard up, the
    /// window splits in each orientation and never shows the stack: the split follows the window's live size by its
    /// width alone, so the keyboard taking half a landscape window's height does not fold it. Then the other way, a
    /// launch on its side turned upright.
    func testRotationKeepsTheSplit() {
        for start in [UIDeviceOrientation.portrait, .landscapeLeft] {
            XCUIDevice.shared.orientation = start
            sleep(1)
            launch(["-DispatchTabsShow", "tab:tmux:app:2", "-terminal.keysShown", "NO"])
            let terminal = app.textViews["Terminal"]
            XCTAssertTrue(terminal.waitForExistence(timeout: 10), "the dev tab's terminal")
            terminal.tap()
            sleep(1)
            let keyboard = app.keyboards.firstMatch.exists
            assertSplit(sidebar: Self.sidebar(window.width))
            shot("rotate-\(start == .portrait ? "upright" : "side")-start-keyboard-\(keyboard)")
            for next in start == .portrait ? [UIDeviceOrientation.landscapeLeft, .portrait, .landscapeRight]
                                           : [.portrait, .landscapeLeft] {
                rotate(next)
                assertSplit(sidebar: Self.sidebar(window.width))
                shot("rotate-\(start == .portrait ? "upright" : "side")-to-\(next.rawValue)")
            }
            app.terminate()
        }
    }

    /// New space (the sidebar's footer) and the strip's New tab are one tap away at every sidebar width, and the
    /// sidebar's bar keeps its four controls out of an overflow menu: full screen either way up, a top half on its side
    /// and the window dragged down to the split's narrowest.
    func testNewIsOneTapAwayAtEverySidebarWidth() {
        launch()
        func check(_ name: String) {
            let new = app.buttons["New space"].firstMatch
            XCTAssertTrue(new.waitForExistence(timeout: 5), name)
            XCTAssertTrue(new.isHittable, name)
            XCTAssertLessThanOrEqual(new.frame.maxX - window.minX, Self.sidebar(window.width) + 1, "\(name): in the sidebar")
            shot("bar-\(name)")
            for control in ["Compact sidebar", "Filter", "Edit"] {
                XCTAssertTrue(app.buttons[control].firstMatch.isHittable, "\(name): \(control) in the bar")
            }
            XCTAssertTrue(app.buttons["New tab"].firstMatch.isHittable, "\(name): the strip's New tab")
            shot("new-\(name)")
            new.tap()
            XCTAssertTrue(app.staticTexts["New space"].waitForExistence(timeout: 5), "\(name): New space")
            app.buttons["Cancel"].firstMatch.tap()
            XCTAssertTrue(new.waitForExistence(timeout: 5))
        }
        check("portrait")
        rotate(.landscapeLeft)
        check("landscape")
        rotate(.portrait)
        arrange("Top")
        while Self.splits(window.width - 60) { drag(by: CGVector(dx: -60, dy: 0)) }
        XCTAssertTrue(Self.splits(window.width), "\(window.width)")
        check("narrowest-\(Int(Self.sidebar(window.width)))")
    }

    /// The sidebar's button folds it to the rail, whose discs switch the space and whose button and Agents unfold it; a
    /// drag of its edge does both ways.
    func testTheSidebarFoldsToTheRail() {
        launch()
        let compact = app.buttons["Compact sidebar"], expand = app.buttons["Expand sidebar"]
        XCTAssertTrue(compact.waitForExistence(timeout: 5))
        compact.tap()
        XCTAssertTrue(expand.waitForExistence(timeout: 5))
        let strip = app.otherElements["pad-strip"]
        XCTAssertEqual(strip.frame.minX - window.minX, 100.5, accuracy: 2, "the tab beside the rail, in the strip's inset")
        XCTAssertFalse(app.buttons["Space switcher"].exists, "the rail names the space")
        shot("rail-portrait")
        rotate(.landscapeLeft)
        shot("rail-landscape")
        let spaces = app.buttons.matching(identifier: "rail-space")
        XCTAssertGreaterThan(spaces.count, 1)
        let other = spaces.matching(NSPredicate(format: "isSelected == NO")).firstMatch, name = other.label
        other.tap()
        let selected = spaces.matching(NSPredicate(format: "isSelected == YES")).firstMatch
        XCTAssertTrue(selected.waitForExistence(timeout: 5))
        XCTAssertEqual(selected.label, name)

        app.buttons["Agents"].firstMatch.tap()
        XCTAssertTrue(compact.waitForExistence(timeout: 5), "Agents unfolds it")
        XCTAssertEqual(app.buttons["pad-section"].label, "Agents")
        sleep(1)
        func edge(_ x: CGFloat) -> XCUICoordinate {
            app.windows.firstMatch.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: x, dy: window.height * 0.6))
        }
        edge(Self.sidebar(window.width)).press(forDuration: 0.1, thenDragTo: edge(110))
        XCTAssertTrue(expand.waitForExistence(timeout: 5), "dragged in")
        sleep(1)
        edge(84).press(forDuration: 0.1, thenDragTo: edge(300))
        XCTAssertTrue(compact.waitForExistence(timeout: 5), "dragged out")
        app.buttons["pad-section"].tap()
        app.buttons["Spaces"].firstMatch.tap()
        assertSplit(sidebar: Self.sidebar(window.width))

        compact.tap()
        XCTAssertTrue(expand.waitForExistence(timeout: 5))
        rotate(.portrait)
        XCTAssertEqual(expand.frame.midY, strip.frame.midY, accuracy: 1.5, "on the strip's row")
        let full = expand.frame.minY - window.minY
        arrange("Top")
        XCTAssertTrue(expand.isHittable)
        XCTAssertGreaterThan(expand.frame.minY - window.minY, full + 10, "under the window controls")
        shot("rail-windowed")
    }

    /// Held, a space on the rail shows its card: its tabs and its menu. (A case of its own: XCTest waits a minute for an
    /// open menu's animations.)
    func testARailSpaceHeldShowsItsCard() {
        launch()
        let compact = app.buttons["Compact sidebar"]
        XCTAssertTrue(compact.waitForExistence(timeout: 5))
        compact.tap()
        let space = app.buttons.matching(identifier: "rail-space").firstMatch
        XCTAssertTrue(space.waitForExistence(timeout: 5))
        space.press(forDuration: 1.2)
        for item in ["New tab", "Rename…"] { XCTAssertTrue(app.buttons[item].firstMatch.waitForExistence(timeout: 5), item) }
        shot("rail-card")
    }

    /// Hide sidebar, held from the sidebar's button.
    private func hideSidebar() {
        let button = app.buttons["Compact sidebar"]
        XCTAssertTrue(button.waitForExistence(timeout: 5))
        button.press(forDuration: 1)
        let hide = app.buttons["Hide sidebar"]
        XCTAssertTrue(hide.waitForExistence(timeout: 5))
        hide.tap()
    }

    /// The sidebar's button, held, hides the sidebar, so the tab spans the window either way up, and the strip's brings
    /// it back where it was.
    func testTheSidebarHidesAndComesBack() {
        launch()
        hideSidebar()
        let show = app.buttons["Show sidebar"]
        XCTAssertTrue(show.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["New space"].firstMatch.isHittable, "the sidebar is out of the window")
        XCTAssertEqual(show.frame.minX - window.minX, 16, accuracy: 6, "the strip's pill at the window's leading edge")
        XCTAssertTrue(app.buttons["Space switcher"].exists, "and the space's capsule")
        shot("sidebar-hidden-portrait")
        rotate(.landscapeLeft)
        XCTAssertTrue(show.exists)
        shot("sidebar-hidden-landscape")
        show.tap()
        XCTAssertTrue(app.buttons["Compact sidebar"].waitForExistence(timeout: 5))
        assertSplit(sidebar: Self.sidebar(window.width))
    }

    /// The next launch comes back as the window was left: the tab beside the sidebar, the sidebar hidden, with no
    /// launch argument naming the tab (`-DispatchSplitMemory YES` lets the sample keep it, as the app does).
    func testALaunchRestoresTheTabAndTheHiddenSidebar() {
        launch(["-DispatchSplitMemory", "YES", "-DispatchTabsShow", "tab:tmux:app:2"])
        hideSidebar()
        XCTAssertTrue(app.buttons["Show sidebar"].waitForExistence(timeout: 5))
        app.terminate()
        launch(["-DispatchSplitMemory", "YES"])
        XCTAssertTrue(app.buttons["Show sidebar"].waitForExistence(timeout: 10), "the tab, the sidebar hidden")
        XCTAssertFalse(app.buttons["New space"].firstMatch.isHittable)
        shot("restored-hidden-sidebar")
        app.buttons["Show sidebar"].tap()
        XCTAssertTrue(app.buttons["Compact sidebar"].waitForExistence(timeout: 5))
        app.terminate()
        launch(["-DispatchSplitMemory", "YES"])
        XCTAssertTrue(app.otherElements["pad-strip"].waitForExistence(timeout: 10), "the tab beside the sidebar")
        XCTAssertTrue(app.buttons["New space"].firstMatch.isHittable)
    }

    /// A half upright and Slide Over are the iPhone's stack, the open tab on top with its back pill; Back shows Spaces
    /// with its tab bar, a row pushes; filling the screen again splits the same path, the tab beside the sidebar.
    func testNarrowWindowsStack() {
        launch()
        arrange("Left")
        XCTAssertLessThan(window.width, 655.5)
        assertStackedTab()
        shot("half-portrait-tab")
        app.buttons.matching(backPill).firstMatch.tap()
        XCTAssertTrue(app.buttons["Edit"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Spaces"].exists, "the section chips")
        shot("half-portrait-spaces")
        // The tree's space row pushes its tabs (P2), whose row opens the tab.
        let docs = app.buttons.matching(NSPredicate(format: "identifier == 'space-row' AND label == 'docs'")).firstMatch
        XCTAssertTrue(docs.waitForExistence(timeout: 5))
        docs.tap()
        XCTAssertTrue(app.staticTexts["claude"].firstMatch.waitForExistence(timeout: 5))
        app.staticTexts["claude"].firstMatch.tap()
        assertStackedTab()

        arrange("Enter Slide Over")
        XCTAssertLessThan(window.width, 400)
        shot("slide-over-tab")
        assertStackedTab()

        arrange("Fill")
        assertSplit(sidebar: Self.sidebar(window.width))
        let pushed = tabs.buttons["claude"]
        XCTAssertTrue(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate(format: "selected == true"), object: pushed)],
                                       timeout: 5) == .completed, "the pushed tab beside the sidebar")
        shot("fill-after-stack")
    }

    /// With a hardware keyboard (a terminal takes the keys as it shows), a terminal opened in the stack of a half window
    /// splits beside the tree when the window fills the screen, and stacks again when it is a half: each way the app
    /// lays out and answers (a terminal built inside the iPad's first layout once spun SwiftUI in an attribute cycle at
    /// full CPU, which these queries would wait out and fail on).
    func testCrossingTheSplitWithAHardwareKeyboard() {
        launch([], hardwareKeyboard: true)
        arrange("Left")
        XCTAssertLessThan(window.width, 655.5)
        let space = app.buttons.matching(NSPredicate(format: "identifier == 'space-row' AND label == 'app'")).firstMatch
        XCTAssertTrue(space.waitForExistence(timeout: 5))
        space.tap()
        let dev = app.buttons.matching(identifier: "space-tab").element(boundBy: 1)
        XCTAssertTrue(dev.waitForExistence(timeout: 5), "the space's tabs")
        dev.tap()
        XCTAssertTrue(app.textViews["Terminal"].waitForExistence(timeout: 10), "the terminal in the stack")
        assertStackedTab()
        for round in 0..<2 {
            arrange("Fill")
            assertSplit(sidebar: Self.sidebar(window.width))
            XCTAssertTrue(app.textViews["Terminal"].waitForExistence(timeout: 10), "\(round): the terminal beside the tree")
            let mode = app.buttons["tab-mode-button"]
            for (title, check) in [("Files", "the split answers"), ("Terminal", "and back")] {
                mode.tap()
                let item = app.buttons[title].firstMatch
                XCTAssertTrue(item.waitForExistence(timeout: 5), "\(round): the menu lists \(title)")
                item.tap()
                let shown = NSPredicate(format: "value BEGINSWITH %@", title)
                XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: shown, object: mode)], timeout: 5),
                               .completed, "\(round): \(check)")
            }
            shot("hardware-keyboard-split-\(round)")
            arrange("Left")
            assertStackedTab()
            XCTAssertTrue(app.textViews["Terminal"].waitForExistence(timeout: 10), "\(round): the terminal in the stack")
            shot("hardware-keyboard-stack-\(round)")
        }
    }

    /// Dragging the window narrower stacks once it is under the split's 655.5 points, and wider splits again, with the
    /// tab on top either way; the columns follow every size between.
    func testLiveResizingAcrossTheThreshold() {
        launch()
        arrange("Top")
        var widths: [CGFloat] = []
        for _ in 0..<6 {
            drag(by: CGVector(dx: -80, dy: 0))
            widths.append(window.width)
            shot("resize-\(Int(window.width))")
            if Self.splits(window.width) { assertSplit(sidebar: Self.sidebar(window.width)) } else { assertStackedTab() }
        }
        XCTAssertTrue(widths.contains { $0 < 655.5 } && widths.contains { $0 >= 655.5 }, "\(widths)")
        shot("resized-narrow")
        for _ in 0..<6 {
            drag(by: CGVector(dx: 80, dy: 0))
            if Self.splits(window.width) { assertSplit(sidebar: Self.sidebar(window.width)) } else { assertStackedTab() }
        }
        shot("resized-wide")
    }

    /// Settings, New host and New chat over the split: system form sheets in the middle of the window, not the
    /// window's width; the split stays underneath.
    func testSheetsOverTheSplit() {
        launch()
        rotate(.landscapeLeft)
        app.buttons["Edit"].tap()
        app.buttons["Settings"].tap()
        let settings = app.navigationBars["Settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 5))
        assertFormSheet(settings)
        shot("sheet-settings")
        settings.buttons["Done"].tap()

        app.buttons["Add host"].tap()
        let newHost = app.navigationBars["New host"]
        XCTAssertTrue(newHost.waitForExistence(timeout: 5))
        assertFormSheet(newHost)
        shot("sheet-new-host")
        app.buttons["Cancel"].tap()
        app.buttons["Done"].firstMatch.tap()

        app.typeKey("n", modifierFlags: [.command, .option])
        XCTAssertTrue(app.staticTexts["New chat"].waitForExistence(timeout: 5))
        assertFormSheet(app.staticTexts["New chat"])
        shot("sheet-new-chat")
        app.buttons["Close"].tap()
        assertSplit(sidebar: Self.sidebar(window.width))
    }

    /// New tab's space picker is a form sheet in the middle of the window, as the other sheets, either way up: not
    /// the phone's half-height card at the window's bottom (its detents), whose list the screen's edge cut.
    func testTheSpacePickerIsAFormSheet() {
        launch(["-DispatchTabsShow", "pick"])
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            rotate(orientation)
            let bar = app.navigationBars["New tab"]
            XCTAssertTrue(bar.waitForExistence(timeout: 5))
            assertFormSheet(bar)
            XCTAssertLessThan(bar.frame.minY - window.minY, window.height * 0.25, "\(bar.frame) in \(window): not a bottom card")
            let newSpace = app.buttons["New space…"]
            XCTAssertTrue(newSpace.waitForExistence(timeout: 5))
            XCTAssertLessThan(newSpace.frame.maxY, window.maxY - 20, "the list's end is in the sheet")
            shot("space-picker-" + (orientation == .portrait ? "portrait" : "landscape"))
        }
    }

    /// The pointer over a space's row, the filter, Edit, a host's glyph, a pill and a mode: each shows the system's
    /// highlight (plain buttons and interactive glass get none of their own). Screenshots only: the effect is drawn
    /// by the system outside the app's hierarchy.
    func testPointerHover() {
        launch()
        let targets: [(String, XCUIElement)] = [
            ("row", app.buttons["e2e"].firstMatch), ("filter", app.buttons["Filter"].firstMatch),
            ("edit", app.buttons["Edit"]), ("host", app.buttons["mba2 stats"].firstMatch),
            ("pill", tabs.buttons.element(boundBy: 1)),
            ("mode", app.buttons["tab-mode-button"])]
        for (name, element) in targets {
            XCTAssertTrue(element.waitForExistence(timeout: 5), name)
            element.hover()
            sleep(1)
            shot("hover-\(name)")
        }
    }

    /// Rotation, the stack and the split exchanging as the system re-tiles the window, the sidebar hidden and shown,
    /// and live resizing across the
    /// threshold, with a rest before and after each: for a screen recording judged frame by frame
    /// (`scripts/transition-frames.swift`). Each step also checks the state it reached.
    func testTransitions() {
        let pause: UInt32 = 2
        launch()
        sleep(pause)
        rotate(.landscapeLeft)
        sleep(pause)
        assertSplit(sidebar: Self.sidebar(window.width))
        rotate(.portrait)
        sleep(pause)
        arrange("Left")
        sleep(pause)
        assertStackedTab()
        arrange("Fill")
        sleep(pause)
        assertSplit(sidebar: Self.sidebar(window.width))
        hideSidebar()
        sleep(pause)
        app.buttons["Show sidebar"].tap()
        sleep(pause)
        arrange("Top")
        sleep(pause)
        for step in [-100, -100, 100, 100] as [CGFloat] {
            drag(by: CGVector(dx: step, dy: 0), duration: 0.3)
            sleep(pause)
        }
    }

    /// A sheet's bar narrower than the window, in its middle and clear of its edges: the system's form sheet.
    private func assertFormSheet(_ element: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        let frame = element.frame
        XCTAssertLessThan(frame.width, window.width * 0.8, "\(frame) in \(window)", file: file, line: line)
        XCTAssertGreaterThan(frame.minX - window.minX, 60, "\(frame) in \(window)", file: file, line: line)
        XCTAssertEqual(frame.midX, window.midX, accuracy: 2, "\(frame) in \(window)", file: file, line: line)
    }

    /// `MobileSplit`'s iPad rules, restated (the UI tests do not link the app): the sidebar for a window `width` wide,
    /// and whether it splits.
    static func sidebar(_ width: CGFloat) -> CGFloat { min(320, max(280, (width - 448).rounded(.down))) }
    static func splits(_ width: CGFloat) -> Bool { width >= 655.5 }
}
