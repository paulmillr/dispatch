import AppKit
import DispatchWire
import SwiftUI
import XCTest
@testable import DispatchApp

@MainActor
final class PrefixKeysTests: RecordedCase {
    /// The indicator and the ⌘/ sheet name keys as the Mac writes them, the server's own prefix included.
    func testPrefixKeysAreNamedAndListedForTheSheet() throws {
        XCTAssertEqual(PrefixKey(tmux: "C-a")?.symbol, "⌃A")
        XCTAssertEqual(PrefixKey(tmux: "S-Up")?.symbol, "⇧↑")
        XCTAssertEqual(PrefixKey(tmux: "%")?.symbol, "%")
        let table = try XCTUnwrap(PrefixTable.tmux(prefix: "C-a", repeatTime: "500", keys: [
            "bind-key -T prefix c new-window", "bind-key -T prefix 0 select-window -t :=0",
            "bind-key -T prefix 1 select-window -t :=1", "bind-key -T prefix y run-shell true",
            "bind-key -r -T prefix S-Left refresh-client -L 10",
        ]))
        let rows = ShortcutRow.prefixRows(table)
        XCTAssertEqual(rows.first?.key, "⌃A 0…1")
        XCTAssertTrue(rows.contains { $0.key == "⌃A c" && $0.explanation == "new tab" })
        XCTAssertEqual(table.rejected.count, 2)
        XCTAssertEqual(rows.map(\.key), ["⌃A 0…1", "⌃A c", "⌃A ⌃A"], "Keys Dispatch refuses are not listed")
        XCTAssertEqual(rows.last?.key, "⌃A ⌃A")
    }

    /// The ⌘/ sheet's key names: modifiers join their key with "+", a word's hyphen and a sentence's space stay.
    func testShortcutSheetNamesKeys() {
        let named = ShortcutKeyStyle.named
        XCTAssertEqual(named("⇧⌘C"), "shift+cmd+C")
        XCTAssertEqual(named("⌃⌘1…5"), "ctrl+cmd+1…5")
        XCTAssertEqual(named("⌘[ / ⌘]"), "cmd+[ / cmd+]")
        XCTAssertEqual(named("⌃⇥ / ⌃⇧⇥"), "ctrl+tab / ctrl+shift+tab")
        XCTAssertEqual(named("⌘+ / ⌘- / ⌘0"), "cmd++ / cmd+- / cmd+0")
        XCTAssertEqual(named("⌘-click"), "cmd-click")
        XCTAssertEqual(named("open a link · hold ⌘ to see where"), "open a link · hold cmd to see where")
        XCTAssertEqual(named("⌥↓ / ⌥↑"), "opt+down / opt+up")
        XCTAssertEqual(named("⇧⌘⏎"), "shift+cmd+return")
        XCTAssertEqual(named("↑↓ / ⎋"), "up down / esc")
        XCTAssertEqual(named("right-click"), "right-click")
    }

    /// The sheet's two key columns: modifiers flush against the key, shared modifiers once, a prefix in the modifiers'
    /// place; a pair with different modifiers spans both, and a word with ⌘ in it is all key.
    func testShortcutSheetSplitsChordsIntoColumns() {
        func chord(_ key: String) -> [String]? { ShortcutRow(key, "").chord.map { [$0.modifiers, $0.key] } }
        XCTAssertEqual(chord("⇧⌘1…9"), ["⇧⌘", "1…9"])
        XCTAssertEqual(chord("⌥⌘[ ]"), ["⌥⌘", "[ ]"])
        XCTAssertEqual(chord("⌘\\"), ["⌘", "\\"])
        XCTAssertEqual(chord("⌥↓ / ⌥↑"), ["⌥", "↓ / ↑"])
        XCTAssertEqual(chord("⌘+ / ⌘- / ⌘0"), ["⌘", "+ / - / 0"])
        XCTAssertEqual(chord("⌃B c"), ["⌃B", "c"])
        XCTAssertEqual(chord("⌘-click"), ["", "⌘-click"])
        XCTAssertEqual(chord("right ⌘"), ["right ⌘", ""])
        XCTAssertEqual(chord("⌃1…4, 6, 8"), ["⌃", "1…4, 6, 8"])
        XCTAssertEqual(chord("⌃B 0…9"), ["⌃B", "0…9"])
        XCTAssertEqual(chord("⎋ twice"), ["", "⎋ twice"])
        XCTAssertNil(chord("⌥⏎ / ⇧⏎"))
        XCTAssertNil(chord("⇥ / ⇧⇥"))
    }

    /// The sheet opens on the everyday keys, a tab's beside a space's; the rest wait under More.
    func testShortcutSheetSplitsEverydayKeysFromMore() {
        let main = (ShortcutLine.objects + ShortcutLine.actions).flatMap(\.keys)
        let more = ShortcutRow.secondary.map(\.key) + ShortcutRow.windowRows(KeyGroups()).map(\.key)
        for key in ["⌘T", "⌘N", "⌘W", "⇧⌘W", "⌘D", "⇧⌘D", "⇧⌘C", "⇧⌘F", "⌘\\"] {
            XCTAssertTrue(main.contains(key), key); XCTAssertFalse(more.contains(key), key)
        }
        // Left out to keep the sheet short: pane stepping, the sidebar's second key.
        for key in ["⌥⌘[ ]", "⌃⌘S"] { XCTAssertFalse(main.contains(key), key) }
        for key in ["⇧⌘N", "⏎", "⌃⇥", "⌃⇧⇥", "⌘P", "⌃⌘1…4"] {
            XCTAssertTrue(more.contains(key), key); XCTAssertFalse(main.contains(key), key)
        }
    }

    /// An unbound digit group leaves its cells empty, the other column staying; layouts without keys have no line.
    func testShortcutSheetTableFollowsTheKeyGroups() {
        let store = KeyGroupsStore.shared, previous = store.current
        defer { store.current = previous }
        store.current = KeyGroups()
        XCTAssertEqual(ShortcutLine.objects.map(\.keys), [["⌘1…9", "⇧⌘1…9"], ["⌘[ ]", "⇧⌘[ ]"], ["⌘T", "⌘N"], ["⌘W", "⇧⌘W"]])
        store.current.tabs = []; store.current.splits = []
        XCTAssertNil(ShortcutLine.objects[0].first)
        XCTAssertEqual(ShortcutLine.objects[0].second?.key, "⇧⌘1…9")
        XCTAssertFalse(ShortcutLine.actions.contains { $0.label == "layout" })
    }

    /// The sheet fits without scrolling and stays small, its keys as symbols or by name; More widens nothing.
    func testShortcutSheetIsSmall() async throws {
        try DesktopTestSupport.requireUnlocked(); AppFont.register()
        let style = ShortcutKeyStyle.shared, names = style.names, theme = SidebarThemeStore.shared.current
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 300), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.orderOut(nil); window.contentView = nil; style.names = names; SidebarThemeStore.shared.current = theme }
        SidebarThemeStore.shared.current = .light
        window.appearance = NSAppearance(named: .aqua)
        func show(_ name: String) async throws -> NSSize {
            let host = NSHostingView(rootView: WorkspaceShortcutSheet().environment(\.appTypography, AppTypography(contentSize: 14)))
            let size = host.fittingSize
            window.setContentSize(size); window.contentView = host
            window.makeKeyAndOrderFront(nil)
            try await Task.sleep(for: .milliseconds(250))
            _ = try await PresentationTestSupport.capture(window, named: "shortcut-sheet-\(name)", in: "ui-audit")
            return size
        }
        style.names = false
        let symbols = try await show("symbols")
        XCTAssertLessThan(symbols.width, 340); XCTAssertLessThan(symbols.height, 320)
        style.names = true
        let named = try await show("names")
        XCTAssertLessThan(named.width, 480); XCTAssertLessThan(named.height, 320)
        style.names = false
        _ = try await show("symbols")
        let more = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("shortcut-sheet-more", in: window).first)
        try PresentationTestSupport.click(window, at: NSPoint(x: more.midX, y: more.midY))
        try await Task.sleep(for: .milliseconds(250))
        let host = try XCTUnwrap(window.contentView)
        window.setContentSize(host.fittingSize)
        try await Task.sleep(for: .milliseconds(250))
        _ = try await PresentationTestSupport.capture(window, named: "shortcut-sheet-more", in: "ui-audit")
        XCTAssertLessThanOrEqual(host.fittingSize.width, 360)
        print("Shortcut sheet: symbols=\(symbols), names=\(named), more=\(host.fittingSize)")
    }

    private func key(_ code: UInt16, _ text: String, _ flags: NSEvent.ModifierFlags = [], up: Bool = false,
                     repeating: Bool = false, at time: TimeInterval = 0) -> NSEvent {
        NSEvent.keyEvent(with: up ? .keyUp : .keyDown, location: .zero, modifierFlags: flags, timestamp: time, windowNumber: 0,
                         context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: repeating, keyCode: code)!
    }
    private var prefix: NSEvent { key(11, "b", .control) }

    /// ⌃B arms only its terminal; the next key runs a binding or cancels, and every consumed key's
    /// release and repeats stay out of the terminal. ⌃B twice and Command chords are not consumed.
    func testPrefixSequencesRunBindingsAndLeaveOtherKeysToTheTerminal() {
        let keys = PrefixKeys(), surface = System.uuid(), other = System.uuid()
        var table: PrefixTable? = PrefixTable.tmuxDefaults
        var performed: [PrefixAction] = []
        keys.table = { _ in table }
        keys.perform = { action, target in XCTAssertEqual(target, surface); performed.append(action) }

        XCTAssertFalse(keys.handle(key(8, "c"), surface: surface), "Unarmed keys belong to the terminal")
        XCTAssertTrue(keys.handle(prefix, surface: surface))
        XCTAssertEqual(keys.armed, surface)
        XCTAssertTrue(keys.handle(key(11, "b", .control, repeating: true), surface: surface), "Holding ⌃B does not send it")
        XCTAssertEqual(keys.armed, surface)
        XCTAssertTrue(keys.handle(key(23, "%", .shift), surface: surface))
        XCTAssertNil(keys.armed)
        XCTAssertEqual(performed, [.splitRight])
        XCTAssertTrue(keys.swallowsKeyUp(key(23, "%", up: true)))
        XCTAssertFalse(keys.swallowsKeyUp(key(23, "%", up: true)), "Only the consumed press's release is swallowed")

        XCTAssertTrue(keys.handle(prefix, surface: surface))
        XCTAssertFalse(keys.handle(prefix, surface: surface), "⌃B twice sends ⌃B to the terminal")
        XCTAssertNil(keys.armed)
        for cancel in [key(53, "\u{1B}"), key(7, "y")] {
            XCTAssertTrue(keys.handle(prefix, surface: surface))
            XCTAssertTrue(keys.handle(cancel, surface: surface), "Escape and unbound keys cancel without reaching the terminal")
        }
        XCTAssertTrue(keys.handle(prefix, surface: surface))
        XCTAssertFalse(keys.handle(key(17, "t", .command), surface: surface), "Command chords stay the app's")
        XCTAssertNil(keys.armed)
        XCTAssertTrue(keys.handle(prefix, surface: other))
        XCTAssertFalse(keys.handle(key(8, "c"), surface: surface), "Another terminal's prefix does not complete here")
        XCTAssertEqual(performed, [.splitRight])

        // A repeatable binding repeats without the prefix within repeat-time; then keys are typed again.
        XCTAssertTrue(keys.handle(prefix, surface: surface))
        XCTAssertTrue(keys.handle(key(126, "\u{F700}", at: 10), surface: surface))
        XCTAssertTrue(keys.handle(key(126, "\u{F700}", at: 10.3), surface: surface))
        XCTAssertFalse(keys.handle(key(126, "\u{F700}", at: 11), surface: surface))
        XCTAssertEqual(performed.suffix(2), [.tmux("select-pane -U"), .tmux("select-pane -U")])

        // Option and digit keys, and no table leaves ⌃B to the terminal.
        for (event, action): (NSEvent, PrefixAction) in [
            (key(18, "1", .option), .layout(.columns)), (key(29, "0"), .selectWindow(0)),
        ] {
            XCTAssertTrue(keys.handle(prefix, surface: surface))
            XCTAssertTrue(keys.handle(event, surface: surface))
            XCTAssertEqual(performed.last, action)
        }
        table = nil
        XCTAssertFalse(keys.handle(prefix, surface: surface))
    }

    /// A tmux server's own prefix, repeat time and prefix table, as `show-options` and
    /// `list-keys -T prefix` print them: escaped keys, confirmed kills, and server commands that
    /// keep one control reply; command lists and client UI stay unbound.
    func testTmuxTableFollowsTheServersBindings() throws {
        let table = try XCTUnwrap(PrefixTable.tmux(prefix: "C-a\n", repeatTime: "300", keys: [
            "bind-key    -T prefix \\\"      split-window",
            "bind-key    -T prefix \\%      split-window -h -c \"#{pane_current_path}\"",
            "bind-key    -T prefix x       confirm-before -p \"kill-pane #P? (y/n)\" kill-pane",
            "bind-key    -T prefix \\;      last-pane",
            "bind-key -r -T prefix M-Up    resize-pane -U 5",
            "bind-key    -T prefix 3       select-window -t :=3",
            "bind-key    -T prefix r       source-file ~/.tmux.conf \\; display-message reloaded",
            "bind-key    -T prefix :       command-prompt",
            "bind-key    -T copy-mode-vi v send-keys -X begin-selection",
        ]))
        XCTAssertEqual(table.prefix, PrefixKey("a", control: true))
        XCTAssertEqual(table.repeatTime, 0.3)
        XCTAssertEqual(table.bindings, [
            PrefixKey("\""): PrefixBinding(action: .splitDown),
            PrefixKey("%"): PrefixBinding(action: .splitRight),
            PrefixKey("x"): PrefixBinding(action: .closePane),
            PrefixKey(";"): PrefixBinding(action: .tmux("last-pane")),
            PrefixKey("Up", option: true): PrefixBinding(action: .tmux("resize-pane -U 5"), repeats: true),
            PrefixKey("3"): PrefixBinding(action: .selectWindow(3)),
        ])
        XCTAssertNil(PrefixTable.tmux(prefix: "None", repeatTime: "500", keys: []), "No prefix, no prefix keys")
    }
}

/// The tmux configuration audit (test/tmux-config-audit.py has the live-server side).
extension PrefixKeysTests {
    /// T1/T4: both session prefixes arm the helper's table; unsupported bindings are refused and every ended sequence refreshes it.
    func testServerTableArmsOnBothPrefixesAndRefusesUnsupportedBindings() throws {
        let reply = Api.MuxPrefixTable(key: "C-a", repeatMs: 1234, bindings: [
            .init(key: "c", command: "split-window -h", repeat: false),
            .init(key: "h", command: #"new-window -n logs "tail -f /tmp/app.log""#, repeat: false),
            .init(key: "\\%", command: "split-window -h", repeat: false),
            .init(key: "Up", command: "select-pane -U", repeat: true),
        ], prefix2: "F12")
        let table = try XCTUnwrap(PrefixTable.tmux(server: reply))
        XCTAssertEqual(table.prefix, PrefixKey("a", control: true))
        XCTAssertEqual(table.prefix2, PrefixKey("F12"))
        XCTAssertEqual(table.repeatTime, 1.234, accuracy: 0.0001)
        XCTAssertEqual(table.bindings[PrefixKey("c")], PrefixBinding(action: .splitRight))
        XCTAssertEqual(table.bindings[PrefixKey("%")], PrefixBinding(action: .splitRight))
        XCTAssertEqual(table.bindings[PrefixKey("Up")], PrefixBinding(action: .tmux("select-pane -U"), repeats: true))
        XCTAssertEqual(table.rejected, [PrefixKey("h"): #"new-window -n logs "tail -f /tmp/app.log""#])
        XCTAssertNil(PrefixTable.tmux(server: .init(key: "None", repeatMs: 500, bindings: [], prefix2: nil)))
        XCTAssertNil(PrefixTable.tmux(server: .init(key: "C-a", repeatMs: nil, bindings: [], prefix2: "None"))?.prefix2)

        let keys = PrefixKeys(), surface = System.uuid()
        var performed: [PrefixAction] = [], refused: [String] = []
        keys.table = { _ in table }
        keys.perform = { action, _ in performed.append(action) }
        keys.reject = { command, _ in refused.append(command) }
        var ended = 0
        keys.finished = { _ in ended += 1 }
        XCTAssertFalse(keys.handle(prefix, surface: surface), "⌃B is not this server's prefix")
        XCTAssertTrue(keys.handle(key(0, "a", .control), surface: surface))
        XCTAssertTrue(keys.handle(key(8, "c"), surface: surface))
        XCTAssertTrue(keys.handle(key(111, "\u{F70F}"), surface: surface), "prefix2 arms the same table")
        XCTAssertTrue(keys.claims(key(4, "h"), surface: surface))
        XCTAssertTrue(keys.handle(key(4, "h"), surface: surface))
        XCTAssertNil(keys.armed)
        XCTAssertEqual(performed, [.splitRight])
        XCTAssertEqual(refused, [#"new-window -n logs "tail -f /tmp/app.log""#])
        XCTAssertTrue(keys.handle(key(111, "\u{F70F}"), surface: surface))
        XCTAssertFalse(keys.handle(key(111, "\u{F70F}"), surface: surface), "prefix2 twice sends it to the terminal")
        XCTAssertTrue(keys.handle(key(0, "a", .control), surface: surface))
        XCTAssertTrue(keys.handle(key(53, "\u{1B}"), surface: surface))
        XCTAssertTrue(keys.handle(key(0, "a", .control), surface: surface))
        XCTAssertTrue(keys.handle(key(7, "y"), surface: surface), "An unbound key ends the sequence")
        XCTAssertEqual(ended, 5, "Every ended sequence is reported, so the server's table is read again")
    }

    /// A binding the server lists is its text; one the helper would refuse as mux.command (shell command,
    /// substitution, pipe or redirection characters, a list, a control) is refused here, so its key says so and nothing goes.
    func testABindingWithShellTextIsRefusedBeforeItIsSent() throws {
        for text in ["select-window -t build!", "select-window -t (build)", "select-window -t $build", "select-pane -t %1 && touch x", "select-pane $(touch x)", "select-pane `touch x`", "select-pane -t x | sh",
                     "select-pane > x", "select-pane < x", "select-pane;touch x", "select-pane -t x;", "resize-pane -Z\ntouch x",
                     "select-pane\u{7}", "send-prefix;", "{ select-pane }"] {
            XCTAssertFalse(PrefixTable.sendable(text), text)
            XCTAssertNil(PrefixTable.tmuxAction(text), text)
        }
        for text in ["select-pane -L", "resize-pane -Z", "select-window -t :=1", "select-layout even-horizontal", "send-prefix", "swap-pane -D"] {
            XCTAssertTrue(PrefixTable.sendable(text), text)
        }
        let table = try XCTUnwrap(PrefixTable.tmux(prefix: "C-b", repeatTime: "500", keys: [
            "bind-key -T prefix k select-pane -t x | sh", "bind-key -T prefix L select-pane -L"]))
        XCTAssertEqual(table.rejected, [PrefixKey("k"): "select-pane -t x | sh"])
        XCTAssertEqual(table.bindings[PrefixKey("L")]?.action, .tmux("select-pane -L"))
        // Sent another way, the workspace refuses it too, in the user's words, before any helper is asked.
        let workspace = HelperWorkspace(workspace: Workspace())
        defer { workspace.stop() }
        workspace.command(7, "select-pane;touch x")
        XCTAssertEqual(workspace.error, "“select-pane;touch x” is a tmux command Dispatch can't run.")
    }

    /// T5: a server binding maps to Dispatch's action only when it does what tmux would; operands Dispatch has no
    /// equivalent for (a name, a program, a size, a target) leave the key refused, never mapped to something else.
    func testTmuxActionsMapOnlyEquivalentCommands() {
        for command in [#"new-window -n logs "tail -f /tmp/app.log""#, "new-window -d", "split-window -h -l 15 -c /tmp",
                        "split-window -b", "kill-pane -t %42", "kill-window -a", "next-window -t :3", "detach-client -a",
                        "switch-client -T custom", "copy-mode -e", "paste-buffer -b named", "break-pane -d",
                        #"command-prompt -T window-target -p index { select-window -t ":%%" }"#,
                        #"command-prompt { rename-window -t :1 "%%" }"#, #"confirm-before -p "kill?" "kill-pane -t %3""#,
                        #"source-file ~/.tmux.conf \; display-message reloaded"#, "display-panes", "command-prompt"] {
            XCTAssertNil(PrefixTable.tmuxAction(command), command)
        }
        for (command, action): (String, PrefixAction) in [
            ("new-window", .newTab), (##"new-window -c "#{pane_current_path}""##, .newTab),
            (##"split-window -h -c "#{pane_current_path}""##, .splitRight), ("split-window -v", .splitDown), ("split-window", .splitDown),
            ("kill-pane", .closePane), (##"confirm-before -p "kill-window #W? (y/n)" kill-window"##, .closeTab),
            (##"command-prompt -I "#W" { rename-window "%%" }"##, .renameTab), (#"command-prompt "rename-session '%%'""#, .renameSpace),
            (#"command-prompt { find-window -Z "%%" }"#, .searchSpaces), ("choose-tree -Zs", .searchSpaces),
            ("next-window -a", .nextAttention), ("copy-mode -u", .scrollPageUp), ("paste-buffer -p", .paste),
            ("list-keys -N", .shortcuts), ("select-window -t :=7", .selectWindow(7)), ("select-layout tiled", .layout(.grid)),
            ("resize-pane -U 5", .tmux("resize-pane -U 5")), ("send-prefix", .tmux("send-prefix")),
        ] {
            XCTAssertEqual(PrefixTable.tmuxAction(command), action, command)
        }
        // tmux's own default table keeps every mapping it had, and refuses nothing.
        XCTAssertTrue(PrefixTable.tmuxDefaults.rejected.isEmpty, "\(PrefixTable.tmuxDefaults.rejected)")
        XCTAssertEqual(PrefixTable.tmuxDefaults.bindings.count, 59)
        XCTAssertEqual(PrefixTable.tmuxDefaults.bindings[PrefixKey(",")]?.action, .renameTab)
        XCTAssertEqual(PrefixTable.tmuxDefaults.bindings[PrefixKey("s")]?.action, .searchSpaces)
    }
}
