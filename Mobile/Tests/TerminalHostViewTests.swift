import DispatchWire
import Foundation
import UIKit
import XCTest
@_spi(Test) import Term
@testable import DispatchMobile

/// The host view with a scripted feed: output shown, the grid sent with the attach and again on every size change
/// (rotation, keyboard, zoom), keys from the software keyboard, the capsule and hardware keyboards encoded for the
/// program, selection and copy, and finger scrolling through the local scrollback into the server's history.
@MainActor
final class TerminalHostViewTests: RecordedCase {
    private var windows: [UIWindow] = []

    override func tearDownCase() async throws { try await AppReplay.retire {
        for window in windows { window.isHidden = true }
        windows.removeAll()
        for controller in controllers { controller.disappear() }
        controllers.removeAll()
    } }

    private var controllers: [TerminalController] = []

    /// The feed's terminal in a host view, in a window, attached.
    private func host(_ feed: ScriptedTerminalFeed, size: CGSize = CGSize(width: 402, height: 600),
                      scrollback: TerminalScrollback = .unknown) async throws -> TerminalHostView {
        try await makeController(feed, size: size, scrollback: scrollback).hostView
    }

    private func makeController(_ feed: ScriptedTerminalFeed, size: CGSize = CGSize(width: 402, height: 600),
                            scrollback: TerminalScrollback = .unknown) async throws -> TerminalController {
        let controller = TerminalController(feed: feed, scrollback: scrollback, configuration: TerminalConfiguration())
        // The full capsule on any simulator (an iPad's forwards the Mac's keyboard, which would collapse it).
        controller.hardwareKeyboard = HardwareKeyboard(attached: false)
        controllers.append(controller)
        windows.append(TerminalTestWindow.show(controller.hostView, size: size))
        controller.appear()
        try await TestSupport.eventually { !feed.record.attachments.isEmpty }
        return controller
    }

    private func sent(_ feed: ScriptedTerminalFeed, _ expected: String, file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(file: file, line: line, diagnostic: "sent \(String(reflecting: String(decoding: feed.record.sent, as: UTF8.self)))") {
            String(decoding: feed.record.sent, as: UTF8.self) == expected
        }
    }

    private func real(_ terminal: TestSupport.Terminal, size: CGSize = CGSize(width: 402, height: 600)) async throws -> TerminalController {
        let controller = TerminalController(feed: terminal.feed, configuration: TerminalConfiguration())
        controller.hardwareKeyboard = HardwareKeyboard(attached: false)
        controllers.append(controller)
        windows.append(TerminalTestWindow.show(controller.hostView, size: size))
        controller.appear()
        try await TestSupport.eventually { terminal.sizes.last == controller.hostView.session.currentSize }
        try await terminal.output(Data("\u{1B}[?1l\u{1B}[?2004l\u{1B}[2J\u{1B}[H".utf8) + terminal.initial)
        return controller
    }

    private func received(_ terminal: TestSupport.Terminal, _ expected: String, file: StaticString = #filePath, line: UInt = #line) async throws {
        try await TestSupport.eventually(file: file, line: line) {
            String(decoding: try await terminal.input(), as: UTF8.self) == expected
        }
    }

    func testAttachShowsTheOutputAtTheViewsGrid() async throws {
        let feed = try await TestSupport.fixtureTerminal(TerminalFixtures.viteDev)
        let view = try await real(feed).hostView
        try await TestSupport.eventually { view.visibleText().contains("~/src/app $ pnpm dev") }
        let size = try XCTUnwrap(feed.sizes.first)
        XCTAssertEqual(size, view.session.currentSize)
        // 402 points less 2 x 14 padding, in cells of 12 point JetBrains Mono drawn at Source Code Pro's apparent size
        // (10.67 points, `TerminalFontScale`): about 58 columns.
        XCTAssertGreaterThanOrEqual(size.columns, 52)
        XCTAssertLessThanOrEqual(size.columns, 63)
        XCTAssertGreaterThan(size.cellHeight, size.cellWidth)
    }

    /// Rotation and the keyboard change the view's size: the new grid goes through the feed once per change.
    func testSizeChangesResizeThroughTheFeed() async throws {
        let feed = try await TestSupport.fixtureTerminal(TerminalFixtures.viteDev)
        let view = try await real(feed).hostView
        let portrait = view.session.currentSize
        view.window?.frame = CGRect(x: 0, y: 0, width: 874, height: 402)
        view.window?.layoutIfNeeded()
        try await TestSupport.eventually { feed.sizes.last?.columns ?? 0 > portrait.columns }
        let landscape = try XCTUnwrap(feed.sizes.last)
        XCTAssertLessThan(landscape.rows, portrait.rows)
        XCTAssertEqual(landscape, view.session.currentSize)
        let count = feed.sizes.count
        view.setNeedsLayout()
        view.layoutIfNeeded()
        XCTAssertEqual(feed.sizes.count, count, "An unchanged grid is not sent again")
        // The keyboard takes the bottom: fewer rows, the same columns.
        view.window?.frame = CGRect(x: 0, y: 0, width: 874, height: 250)
        view.window?.layoutIfNeeded()
        try await TestSupport.eventually { feed.sizes.last?.rows ?? 0 < landscape.rows }
        XCTAssertEqual(feed.sizes.last?.columns, landscape.columns)
    }

    /// Pinch zoom: a larger font means fewer cells, sent through the feed; sizes stay in half points within bounds.
    func testZoomChangesTheFontAndResizes() async throws {
        let feed = try await TestSupport.fixtureTerminal(TerminalFixtures.viteDev)
        let view = try await real(feed).hostView
        let before = view.session.currentSize
        var bigger = view.configuration
        bigger.fontSize = 18
        view.configure(bigger)
        try await TestSupport.eventually { (feed.sizes.last?.columns ?? .max) < before.columns }
        XCTAssertGreaterThan(feed.sizes.last!.cellHeight, before.cellHeight)
        XCTAssertEqual(TerminalConfiguration.zoomed(12, scale: 1.5), 18)
        XCTAssertEqual(TerminalConfiguration.zoomed(12, scale: 1.13), 13.5)
        XCTAssertEqual(TerminalConfiguration.zoomed(12, scale: 0.1), 7)
        XCTAssertEqual(TerminalConfiguration.zoomed(12, scale: 9), 28)
        XCTAssertEqual(TerminalConfiguration.zoomed(12, scale: .nan), 12)
    }

    func testSoftwareKeyboardTextReturnAndBackspace() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data())
        let view = try await real(feed).hostView
        view.insertText("ls -la")
        view.insertText("\n")
        view.deleteBackward()
        view.insertText("\t")
        try await received(feed, "ls -la\r\u{7F}\t")
    }

    func testInputMethodPreeditIsSentWhenCommitted() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data())
        let view = try await real(feed).hostView
        view.setMarkedText("に", selectedRange: NSRange(location: 1, length: 0))
        XCTAssertNotNil(view.markedTextRange)
        XCTAssertEqual(view.text(in: view.markedTextRange!), "に")
        view.deleteBackward()
        let input = try await feed.input()
        XCTAssertTrue(input.isEmpty, "Nothing reaches the program while composing")
        view.insertText("日本")
        XCTAssertNil(view.markedTextRange)
        try await received(feed, "日本")
    }

    /// The capsule's Ctrl and Alt apply to the next key typed on the software keyboard, then release.
    func testCapsuleModifiersApplyToTheNextKey() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data())
        let controller = try await real(feed)
        let view = controller.hostView
        controller.tap(.ctrl)
        view.insertText("c")
        XCTAssertEqual(controller.capsule.ctrl, .off)
        controller.tap(.alt)
        view.insertText("x")
        view.insertText("y")
        controller.press(.escape)
        controller.press(.tab)
        try await received(feed, "\u{3}\u{1B}xy\u{1B}\t")
    }

    func testArrowKeysFollowTheCursorKeyMode() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data())
        let controller = try await real(feed)
        let view = controller.hostView
        try await feed.output(Data("\u{1B}[?1l\u{1B}[?2004l\u{1B}[>0u".utf8), size: view.session.currentSize) { !$0.cursorKeys && !$0.bracketedPaste && $0.kitty == 0 }
        controller.dpadDown()
        controller.dpadUp()
        controller.clusterKeyDown(.up)
        controller.clusterKeyUp()
        try await received(feed, "\u{1B}[A")
        // vim and htop switch to application cursor keys.
        try await feed.output(Data("\u{1B}[?1h".utf8), size: view.session.currentSize) { $0.cursorKeys }
        controller.clusterKeyDown(.left)
        controller.clusterKeyUp()
        controller.clusterKeyDown(.enter)
        controller.clusterKeyUp()
        try await received(feed, "\u{1B}[A\u{1B}OD\r")
    }

    func testHardwareKeyCommands() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data())
        let view = try await real(feed).hostView
        let command = { (input: String, flags: UIKeyModifierFlags) in
            view.keyCommand(UIKeyCommand(input: input, modifierFlags: flags, action: #selector(TerminalHostView.keyCommand(_:))))
        }
        command("c", .control)
        command("b", .alternate)
        command(UIKeyCommand.inputUpArrow, [])
        command(UIKeyCommand.inputRightArrow, .alternate)
        command(UIKeyCommand.inputEscape, [])
        command(UIKeyCommand.f1, [])
        command("\t", .shift)
        try await received(feed, "\u{3}\u{1B}b\u{1B}[A\u{1B}[1;3C\u{1B}\u{1B}OP\u{1B}[Z")
        XCTAssertGreaterThan(view.keyCommands?.count ?? 0, 100)
    }

    func testPasteIsBracketedWhenTheProgramAsks() async throws {
        let feed = try await TestSupport.fixtureTerminal(Data("\u{1B}[?2004h".utf8))
        let view = try await real(feed).hostView
        try await TestSupport.eventually { feed.feed.safe("\n") }
        view.paste(text: "echo hi")
        try await received(feed, "\u{1B}[200~echo hi\u{1B}[201~")
    }

    func testUnsafePasteSettingPromptsButAllowsBracketedMultiline() async throws {
        let defaults = UserDefaults.standard, key = MobileSettings.autoApproveUnsafePastesKey
        let previous = defaults.object(forKey: key)
        defer { defaults.set(previous, forKey: key) }
        defaults.set(false, forKey: key)
        let feed = try await TestSupport.fixtureTerminal(Data())
        let view = try await real(feed).hostView
        try await feed.output(Data("\u{1B}[?1l\u{1B}[?2004l\u{1B}[>0u".utf8), size: view.session.currentSize) { !$0.cursorKeys && !$0.bracketedPaste && $0.kitty == 0 }
        try await feed.output(Data("\u{1B}[?2004h".utf8), size: view.session.currentSize) { $0.bracketedPaste }
        view.paste(text: "echo one\necho two")
        try await received(feed, "\u{1B}[200~echo one\necho two\u{1B}[201~")
        XCTAssertNil(view.pasteConfirmation)
        try await feed.output(Data("\u{1B}[?2004l".utf8), size: view.session.currentSize) { !$0.bracketedPaste }
        view.paste(text: "echo three\r")
        let alert = try XCTUnwrap(view.pasteConfirmation)
        XCTAssertEqual(alert.title, "Paste text that could run commands?")
        XCTAssertEqual(alert.preferredAction?.title, "Cancel")
        let sent = try await feed.input()
        XCTAssertEqual(String(decoding: sent, as: UTF8.self), "\u{1B}[200~echo one\necho two\u{1B}[201~")
        alert.dismiss(animated: false)
    }

    func testAutomaticPasteApprovalKeepsExistingBehavior() async throws {
        let defaults = UserDefaults.standard, key = MobileSettings.autoApproveUnsafePastesKey
        let previous = defaults.object(forKey: key)
        defer { defaults.set(previous, forKey: key) }
        defaults.set(true, forKey: key)
        let feed = try await TestSupport.fixtureTerminal(Data())
        let view = try await real(feed).hostView
        view.paste(text: "echo one\necho two\r")
        try await received(feed, "echo one\recho two\r")
        XCTAssertNil(view.pasteConfirmation)
    }

    /// A helper pane's paste asks exactly when the surface's would: MobilePaneFeed.safe against the surface itself, for
    /// pastes with and without line breaks, control sequences and the bracketed-paste end marker, in both modes.
    func testHelperPanePasteProtectionIsTheSurfaces() async throws {
        let defaults = UserDefaults.standard, key = MobileSettings.autoApproveUnsafePastesKey
        let previous = defaults.object(forKey: key)
        defer { defaults.set(previous, forKey: key) }
        defaults.set(false, forKey: key)
        let texts = ["echo one", "echo one\n", "echo one\r", "a\r\nb", "\u{1B}[201~", "x\u{1B}[201~\nrm", "tab\there", "\u{1B}[A"]
        for bracketed in [false, true] {
            let feed = try await TestSupport.fixtureTerminal(Data())
            let view = try await real(feed).hostView
            let mode = bracketed ? "\u{1B}[?2004h" : "\u{1B}[?2004l"
            view.session.locked { Array(mode.utf8).withUnsafeBufferPointer { view.session.surface.feed($0) } }
            for text in texts {
                let completion = ClipboardCompletion(contents: [ClipboardContent(mime: Array("text/plain".utf8), data: Array(text.utf8))])
                var refused = false
                do { try view.session.locked { try view.session.surface.completeClipboard(.paste(.standard), completion) } } catch ClipboardError.unsafePaste { refused = true }
                XCTAssertEqual(MobilePaneFeed.safe(Array(text.utf8), bracketed: bracketed), !refused, "\(text.debugDescription) bracketed \(bracketed)")
            }
        }
    }

    /// Long press selects the word under the finger without a click reaching the program; Copy puts it on the
    /// pasteboard; the handles extend it.
    func testSelectionCopyAndHandles() async throws {
        let feed = try await TestSupport.fixtureTerminal(TerminalFixtures.viteDev)
        let view = try await real(feed).hostView
        try await TestSupport.eventually { view.visibleText().contains("localhost") }
        let session = view.session
        // "http://localhost:5173/" starts at column 14 of row 3; Ghostty's word boundaries include ":", so the word
        // under column 20 is "//localhost", from column 19.
        XCTAssertTrue(session.locked { session.surface.touchSelectWord((x: 20, y: 3)) })
        XCTAssertEqual(session.locked { session.surface.readSelection().map { String(decoding: $0, as: UTF8.self) } }, "//localhost")
        view.updateSelectionHandles()
        XCTAssertFalse(view.startHandle.isHidden)
        XCTAssertFalse(view.endHandle.isHidden)
        XCTAssertEqual(view.startHandle.center.x, view.rect(of: (x: 19, y: 3)).minX, accuracy: 0.5)
        // The end handle dragged above the start swaps ends.
        let moved = session.locked { session.surface.touchMoveSelection(.end, to: (x: 2, y: 2)) }
        XCTAssertEqual(moved, .start)
        let ends = try XCTUnwrap(session.locked { session.surface.touchSelection })
        XCTAssertEqual(ends.start?.x, 2)
        XCTAssertEqual(ends.start?.y, 2)
        XCTAssertEqual(ends.end?.x, 19)
        XCTAssertEqual(ends.end?.y, 3)
        XCTAssertTrue(view.canPerformAction(#selector(UIResponder.copy(_:)), withSender: nil))
        view.copy(nil)
        XCTAssertEqual(UIPasteboard.general.string, "vite v6.1.0  ready in 412 ms\n  ➜  Local:   http:/")
        XCTAssertFalse(session.locked { session.surface.hasSelection })
        let input = try await feed.input()
        XCTAssertTrue(input.isEmpty, "Selecting sends nothing to the program")
    }

    /// Scrolling up uses the local scrollback to its top, then asks the server; tmux answers app-owned, after
    /// which the step stays local. Scrolling down returns to the live screen.
    func testFingerScrollingUsesLocalScrollbackThenTheServer() async throws {
        let lines = (1...200).map { "line \($0)" }.joined(separator: "\r\n")
        let feed = ScriptedTerminalFeed(output: Data(lines.utf8), options: .init(scroll: .appOwned))
        let view = try await host(feed)
        XCTAssertEqual(view.scroll.server, .unknown, "No backend kind given: learned from the first answer")
        try await TestSupport.eventually { view.visibleText().contains("line 200") }
        let session = view.session
        let line = view.cellSize.height
        let above = session.locked { session.surface.touchHistoryAbove }
        XCTAssertGreaterThan(above, 100)
        view.scrollBy(points: line * 10 + 1, at: .zero)
        XCTAssertEqual(session.locked { session.surface.touchHistoryAbove }, above - 10)
        XCTAssertTrue(feed.record.scrolls.isEmpty)
        view.scrollBy(points: line * Double(above), at: .zero)
        XCTAssertEqual(session.locked { session.surface.touchHistoryAbove }, 0)
        try await TestSupport.eventually { feed.record.scrolls.count == 1 }
        XCTAssertEqual(feed.record.scrolls[0].lines, 10, "Only the lines past the local top go to the server")
        try await TestSupport.eventually { view.scroll.server == .appOwned }
        view.scrollBy(points: line * 5, at: .zero)
        XCTAssertEqual(feed.record.scrolls.count, 1, "App-owned: the server is not asked again")
        view.scrollBy(points: -line * Double(above + 50), at: .zero)
        XCTAssertEqual(session.locked { session.surface.touchHistoryBelow }, 0)
        XCTAssertTrue(view.visibleText().contains("line 200"))
    }

    /// herdr keeps history on the server: with no local scrollback every step goes there, and back down returns it.
    func testServerHistoryScrollsAndReturns() async throws {
        let feed = ScriptedTerminalFeed(output: Data("$ ".utf8), options: .init(scroll: .server, history: 500))
        let view = try await host(feed)
        let line = view.cellSize.height
        view.scrollBy(points: line * 12, at: CGPoint(x: 30, y: 40))
        try await TestSupport.eventually { view.scroll.serverOffset == 12 && view.scroll.server == .available }
        XCTAssertEqual(feed.record.scrolls.first?.lines, 12)
        XCTAssertEqual(feed.record.scrolls.first?.row, view.cell(at: CGPoint(x: 30, y: 40)).y)
        view.scrollBy(points: -line * 20, at: .zero)
        try await TestSupport.eventually { feed.record.scrolls.count == 2 }
        XCTAssertEqual(feed.record.scrolls[1].lines, -12, "Down returns the server to its live screen, no further")
    }

    /// tmux: the backend kind says the history is the client's, so the server is never asked, even past the top.
    func testTmuxScrollbackStaysLocal() async throws {
        let lines = (1...100).map { "line \($0)" }.joined(separator: "\r\n")
        let feed = ScriptedTerminalFeed(output: Data(lines.utf8), options: .init(scroll: .server, history: 50))
        let view = try await host(feed, scrollback: TerminalScrollback(multiplexer: "tmux"))
        try await TestSupport.eventually { view.visibleText().contains("line 100") }
        view.scrollBy(points: view.cellSize.height * 500, at: .zero)
        XCTAssertEqual(view.session.locked { view.session.surface.touchHistoryAbove }, 0)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(feed.record.scrolls.isEmpty)
    }

    /// A new attachment (a reconnect) clears what the previous one showed before its own output repaints.
    func testReattachStartsFromAnEmptyScreen() async throws {
        let first = try await TestSupport.fixtureTerminal(Data("first attachment".utf8))
        let view = try await real(first).hostView
        try await TestSupport.eventually { view.visibleText().contains("first attachment") }
        let second = try await TestSupport.fixtureTerminal(Data("second".utf8))
        let before = AppHelper.asked.withLock { $0.count }
        view.presence.reattach(second.feed)
        try await second.output(Data("\u{1B}[2J\u{1B}[H".utf8) + second.initial)
        try await TestSupport.eventually { view.visibleText().contains("second") }
        XCTAssertFalse(view.visibleText().contains("first attachment"))
        XCTAssertEqual(AppHelper.asked.withLock { $0.dropFirst(before).filter { if case .pty(.close) = $0.command { true } else { false } }.count }, 1)
    }

    func testProcessExitReachesTheController() async throws {
        let feed = try await TestSupport.exitingTerminal(status: 3)
        let controller = nativeController(feed)
        try await TestSupport.eventually { controller.ended == .exited(3) }
    }

    func testTitleAndWorkingDirectoryForTheHeader() async throws {
        let feed = ScriptedTerminalFeed(output: Data("\u{1B}]2;vim notes.md\u{7}\u{1B}]7;file://localhost/home/paul/src/my%20app\u{7}".utf8))
        let controller = try await makeController(feed)
        try await TestSupport.eventually { controller.title == "vim notes.md" }
        try await TestSupport.eventually { controller.directory == "/home/paul/src/my app" }
        XCTAssertEqual(TerminalSubtitle.text(directory: controller.directory, shell: "/usr/bin/zsh", home: "/home/paul"), "~/src/my app · zsh")
        XCTAssertEqual(TerminalSubtitle.text(directory: "/home/paul", shell: "-bash", home: "/home/paul/"), "~ · bash")
        XCTAssertEqual(TerminalSubtitle.text(directory: "/srv/app", shell: nil, home: "/home/paul"), "/srv/app")
        XCTAssertEqual(TerminalSubtitle.text(directory: nil, shell: "fish -l"), "fish")
        XCTAssertNil(TerminalSubtitle.path(fromWorkingDirectory: "http://example.com/x"))
    }
}

/// Whether `bytes` were parsed (the feed task runs off the main queue): the scripted output is short, so its
/// arrival shows in the bytes the session counted.
@MainActor private func feedParsed(_ view: TerminalHostView, _ bytes: String) -> Bool {
    view.session.frameStats().bytesFed >= bytes.utf8.count
}


extension TestSupport.Terminal {
    /// A program changes its keyboard mode on the host; return once the helper publishes that state.
    @MainActor
    func output(_ bytes: Data, size: TerminalFeedSize, until matches: (Api.PtyState) -> Bool) async throws {
        let observer = MobilePaneFeed(route: feed.route, terminal: feed.terminal)
        let events = observer.attach(size)
        var latest: Api.PtyState?
        var failure: String?
        let reader = Task { @MainActor in
            for await event in events {
                switch event {
                case .state(let state): latest = state
                case .failed(let message): failure = message
                case .exited: failure = "The fixture terminal exited before its mode was published"
                default: break
                }
            }
        }
        defer { reader.cancel(); observer.detach() }
        try await output(bytes)
        try await TestSupport.eventually {
            failure != nil || latest.map(matches) == true
        }
        if let failure { throw HelperFailure(code: "fixture_terminal", message: failure) }
    }
}

extension TerminalHostViewTests {
    private func nativeController(_ feed: MobilePaneFeed) -> TerminalController {
        let controller = TerminalController(feed: feed, configuration: TerminalConfiguration())
        controller.hardwareKeyboard = HardwareKeyboard(attached: false)
        controllers.append(controller)
        windows.append(TerminalTestWindow.show(controller.hostView, size: CGSize(width: 402, height: 600)))
        controller.appear()
        return controller
    }
}
