import AppKit
import Term
@preconcurrency import ScreenCaptureKit
import XCTest
@testable import DispatchApp

@MainActor
enum TerminalTestSupport {
    /// `stepsAfterDrag`: the scrolled view is a recorded step of its own. Without one, a replay may deliver the return to
    /// the bottom together with the drag's scroll, and the test never sees it scrolled back.
    static func assertScrollbar(in terminal: TerminalView, bottomMarker: String, stepsAfterDrag: Bool = false) async throws {
        try await TestSupport.eventually { !terminal.scrollbar.isHidden && terminal.scrollbar.state.canScroll }
        let scrollbar = terminal.scrollbar
        XCTAssertEqual(scrollbar.superview, terminal)
        // Capture the composited window: view caching omits the renderer's Metal
        // layer and cannot reveal a renderer covering the native scrollbar.
        if #available(macOS 14.4, *), let window = terminal.window {
            let content = try await SCShareableContent.currentProcess
            let ownWindow = try XCTUnwrap(content.windows.first { $0.windowID == CGWindowID(window.windowNumber) })
            let configuration = SCStreamConfiguration()
            configuration.width = Int(window.frame.width * window.backingScaleFactor)
            configuration.height = Int(window.frame.height * window.backingScaleFactor)
            configuration.showsCursor = false; configuration.ignoreShadowsSingleWindow = true
            let image = try await SCScreenshotManager.captureImage(
                contentFilter: SCContentFilter(desktopIndependentWindow: ownWindow), configuration: configuration)
            try PresentationTestSupport.save(NSBitmapImageRep(cgImage: image), named: bottomMarker, in: "scrollbar-audit")
        }
        let window = try XCTUnwrap(terminal.window)
        // From the knob's middle to the slot's top, in the window.
        func points() -> (start: NSPoint, end: NSPoint) {
            let knob = scrollbar.rect(for: .knob), slot = scrollbar.rect(for: .knobSlot)
            return (scrollbar.convert(NSPoint(x: knob.midX, y: knob.midY), to: nil),
                    scrollbar.convert(NSPoint(x: knob.midX, y: scrollbar.isFlipped ? slot.minY + 1 : slot.maxY - 1), to: nil))
        }
        func described() -> String {
            let (start, end) = points(), hit = window.contentView?.hitTest(start)
            return "drag \(start) → \(end), scrollbar \(scrollbar.frame) in \(terminal.convert(terminal.bounds, to: nil)), "
                + "proportion \(scrollbar.knobProportion), value \(scrollbar.doubleValue), hidden \(scrollbar.isHidden), "
                + "hit \(hit === scrollbar ? "the scrollbar" : hit === terminal ? "this terminal" : String(describing: hit.map { type(of: $0) }))"
        }
        func scrolledBack() -> Bool { let shown = viewport(terminal: terminal); return !shown.contains(bottomMarker) && !shown.isEmpty }
        // A pane whose split is still settling can have another view under the knob for a moment.
        try await TestSupport.eventually(diagnostic: described()) { window.contentView?.hitTest(points().start) === scrollbar }
        // The grid the drag must keep: the pane's, once its split settled (above), not while it still took its width.
        let size = try XCTUnwrap(terminal.surface).grid, frame = terminal.convert(terminal.bounds, to: nil)
        // A drag AppKit's tracking loop did not take (a replay is faster than the recording's run) is made again.
        for _ in 0..<3 where !scrolledBack() {
            let (start, end) = points()
            // Queue tracking events before mouseDown enters AppKit's nested loop.
            NSApp.postEvent(try PresentationTestSupport.mouseEvent(.leftMouseUp, in: window, at: end), atStart: true)
            NSApp.postEvent(try PresentationTestSupport.mouseEvent(.leftMouseDragged, in: window, at: end), atStart: true)
            window.sendEvent(try PresentationTestSupport.mouseEvent(.leftMouseDown, in: window, at: start))
            try await TestSupport.poll(timeout: .seconds(2)) { scrolledBack() }
        }
        if stepsAfterDrag { try await TestSupport.eventually(diagnostic: described()) { scrolledBack() } }
        XCTAssertTrue(scrolledBack(), "The knob's drag did not scroll back: " + described() + "\n" + viewport(terminal: terminal))
        scrollbar.doubleValue = 1
        XCTAssertTrue(scrollbar.sendAction(scrollbar.action, to: scrollbar.target))
        // The scrollbar skips a row it already shows: a scroll report of the drag that came after it can say the bottom
        // while the view is not, so the bottom is asked again until the view shows it.
        try await TestSupport.eventually(diagnostic: described() + "\n" + viewport(terminal: terminal)) {
            if viewport(terminal: terminal).contains(bottomMarker) { return true }
            scrollbar.doubleValue = 1; _ = scrollbar.sendAction(scrollbar.action, to: scrollbar.target); return false
        }
        let after = try XCTUnwrap(terminal.surface).grid
        let moved = "the pane was \(frame) in the window before the drag, \(terminal.convert(terminal.bounds, to: nil)) after"
        XCTAssertEqual(after.columns, size.columns, "The scrollbar must not resize the terminal grid: " + moved)
        XCTAssertEqual(after.rows, size.rows, moved)
    }

    /// Keep the fixture's root out of echoed commands: readiness belongs to the program's output.
    static func command(_ arguments: [String]) -> String {
        let root = System.environment("DISPATCH_TEST_ROOT")
        return arguments.map { argument in
            guard let root, !root.isEmpty, argument == root || argument.hasPrefix(root + "/") else {
                return HerdrLaunch.quote(argument)
            }
            return "\"${DISPATCH_TEST_ROOT}\"" + HerdrLaunch.quote(String(argument.dropFirst(root.count)))
        }.joined(separator: " ")
    }

    /// An SSH login typed in `tab` is done once its host's helper holds the tab's view: keys typed before reach the local
    /// shell's pty, after it the host's pane. The next keys must not race that move (replay: each recording typed on one
    /// side of it, and a replay that moved first sends them to the other pane).
    static func loggedIn(_ runtime: TerminalRuntime, _ tab: UUID) -> Bool {
        guard let link = runtime.ssh.links.values.first(where: { $0.launch.tabID == tab && $0.shellPID != nil }) else { return false }
        return (runtime.views[tab]?.surface as? PaneBackend)?.route == link.control.route
    }

    /// What `loggedIn` saw, for a login that did not finish: each connection's tab, shell and route, the tab's view and
    /// its screen (ssh's own words when it fell back or failed).
    static func loginState(_ runtime: TerminalRuntime, _ tab: UUID) -> String {
        let links = runtime.ssh.links.values.map {
            "\($0.launch.tabID == tab ? "this tab" : "another tab") shell=\($0.shellPID.map { String($0) } ?? "none") route=\($0.control.route)"
        }
        guard let view = runtime.views[tab] else { return "links=\(links) view=none" }
        let surface = (view.surface as? PaneBackend).map { "pane on route \($0.route)" } ?? view.surface.map { "\(type(of: $0))" } ?? "none"
        return "links=\(links) view=\(surface) screen:\n" + screen(terminal: view)
    }

    static func send(_ command: String, to terminal: TerminalView) {
        terminal.insertText(command, replacementRange: NSRange(location: NSNotFound, length: 0))
        key(36, "\r", terminal)
    }

    /// The shell in `terminal` has read everything typed into it before: a marker on a line of its own (the line killed
    /// first) prints. A program that left its terminal's replies unread when it ended (herdr's startup colour queries,
    /// answered as it exits) leaves them to the shell as typed input, ahead of these keys; the next command is typed clean.
    /// `prompt`: also wait for the prompt after the marker, the line editor reading again. Until a shell's line editor
    /// runs (a login shell still starting) the tty takes typed text in canonical mode, at most MAX_CANON bytes a line
    /// (1024 on macOS): the rest of a longer line is dropped, its Return too, and the command never runs.
    static func settle(_ terminal: TerminalView, prompt: Bool = false, file: StaticString = #filePath, line: UInt = #line) async throws {
        let marker = String(System.uuid().uuidString.prefix(8))
        key(32, "u", terminal, modifiers: .control)
        send("printf 'SHELL_SETTLED_%s\\n' \(marker)", to: terminal)
        try await TestSupport.eventually(file: file, line: line, diagnostic: screen(terminal: terminal)) {
            let text = screen(terminal: terminal)
            guard let printed = text.range(of: "SHELL_SETTLED_\(marker)", options: .backwards) else { return false }
            return !prompt || text[printed.upperBound...].contains { !$0.isWhitespace }
        }
    }

    /// `scrollback`: the app's terminal holds the pane's history (the helper's own terminal: a native pane); a pane a
    /// multiplexer renders (herdr) keeps its history on its server, so the app's terminal holds only its screen.
    static func assertPhysicalTyping(in window: NSWindow, terminal: TerminalView, scrollback: Bool) async throws {
        func key(_ code: UInt16, _ text: String, modifiers: NSEvent.ModifierFlags = []) {
            NSApp.sendEvent(TerminalTestSupport.keyEvent(code, text, in: window, modifiers: modifiers))
            let up = NSEvent.keyEvent(with: .keyUp, location: .zero, modifierFlags: modifiers,
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
            NSApp.sendEvent(up)
        }
        TerminalTestSupport.send("printf 'TYPE_%s\\n' READY; read -r typed; printf 'INPUT_<%s>\\n' \"$typed\"", to: terminal)
        try await TestSupport.eventually { TerminalTestSupport.screen(terminal: terminal).contains("TYPE_READY") }
        window.makeFirstResponder(terminal)
        for (code, text): (UInt16, String) in [(37, "l"), (1, "s"), (36, "\r")] {
            key(code, text)
            try await Task.sleep(for: .milliseconds(75))
        }
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("INPUT_<ls>")
        }
        // Recolor the first character when the command becomes valid, just as
        // syntax-highlighting plugins do. This forces a redraw of existing text.
        TerminalTestSupport.send("PS1='INPUT> '; RPROMPT=; function typing_highlight { if [[ $BUFFER == ls ]]; then region_highlight=('0 2 fg=green'); else region_highlight=('0 1 fg=red'); fi; }; zle -N zle-line-pre-redraw typing_highlight; printf '\\e[2J\\e[H'", to: terminal)
        // ED2 at a prompt keeps the screen in the scrollback (Ghostty #14660); upstream's Vendor/Term (Terminal.swift:948-950) still checks only the bottom row.
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.viewport(terminal: terminal).trimmingCharacters(in: .whitespacesAndNewlines) == "INPUT>"
                && (scrollback ? terminal.surface?.readText(.history).contains("INPUT_<ls>") == true
                    : TerminalTestSupport.screen(terminal: terminal).trimmingCharacters(in: .whitespacesAndNewlines) == "INPUT>")
        }
        for (code, text, expected): (UInt16, String, String) in [(37, "l", "INPUT> l"), (1, "s", "INPUT> ls")] {
            key(code, text)
            try await Task.sleep(for: .milliseconds(75))
            try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
                TerminalTestSupport.viewport(terminal: terminal).trimmingCharacters(in: .whitespacesAndNewlines) == expected
            }
        }
        key(32, "u", modifiers: .control)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.viewport(terminal: terminal).trimmingCharacters(in: .whitespacesAndNewlines) == "INPUT>"
        }
        TerminalTestSupport.send("zle -D zle-line-pre-redraw; unfunction typing_highlight; clear && printf 'TERMINFO_%s\\n' READY", to: terminal)
        try await TestSupport.eventually(diagnostic: TerminalTestSupport.screen(terminal: terminal)) {
            TerminalTestSupport.screen(terminal: terminal).contains("TERMINFO_READY")
        }
    }

    static func keyEvent(_ code: UInt16, _ text: String, in window: NSWindow?,
                         modifiers: NSEvent.ModifierFlags = [], ignoringModifiers: String? = nil) -> NSEvent {
        NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
            windowNumber: window?.windowNumber ?? 0, context: nil, characters: text,
            charactersIgnoringModifiers: ignoringModifiers ?? text, isARepeat: false, keyCode: code)!
    }

    /// A wheel at the terminal's center. A wheel made from a CGEvent sits wherever the Mac's pointer is (AppKit reads it
    /// back as `locationInWindow`: screen coordinates, as it has no window), and the cell under it goes to the helper
    /// with the scroll: placed here, what the app asks no longer depends on where earlier tests or runs left the pointer.
    static func wheel(_ amount: Int32, units: CGScrollEventUnit = .line, at terminal: TerminalView) throws {
        let point = terminal.convert(NSPoint(x: terminal.bounds.midX, y: terminal.bounds.midY), to: nil)
        let event = try XCTUnwrap(CGEvent(scrollWheelEvent2Source: nil, units: units, wheelCount: 1, wheel1: amount, wheel2: 0, wheel3: 0))
        event.location = CGPoint(x: point.x, y: try XCTUnwrap(NSScreen.screens.first).frame.height - point.y)
        let wheel = try XCTUnwrap(NSEvent(cgEvent: event))
        XCTAssertLessThan(hypot(wheel.locationInWindow.x - point.x, wheel.locationInWindow.y - point.y), 1,
                          "A windowless wheel reads its location as screen coordinates: \(wheel.locationInWindow) for \(point)")
        terminal.scrollWheel(with: wheel)
    }

    static func key(_ code: UInt16, _ text: String, _ terminal: TerminalView, modifiers: NSEvent.ModifierFlags = []) {
        terminal.keyDown(with: keyEvent(code, text, in: terminal.window, modifiers: modifiers))
    }

    static func screen(terminal: TerminalView) -> String {
        guard let surface = terminal.surface else { return "" }
        return screen(surface: surface)
    }

    static func screen(surface: any TerminalBackend) -> String {
        surface.readText(.screen)
    }

    static func viewport(terminal: TerminalView) -> String {
        guard let surface = terminal.surface else { return "" }
        return surface.readText(.viewport)
    }
}
