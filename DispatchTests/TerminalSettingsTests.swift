import DispatchCore
import Term
import TermApple
import XCTest
@testable import DispatchApp

/// Settings for people coming from other terminals: the cursor, scrollback, which Option keys are Alt, and the
/// shell new local tabs run.
@MainActor
final class TerminalSettingsTests: RecordedCase {
    func testDefaultsAndRoundTrip() throws {
        let fresh = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8))
        XCTAssertEqual(fresh.cursor, .block)
        XCTAssertTrue(fresh.cursorBlink)
        XCTAssertEqual(fresh.scrollback, .automatic)
        XCTAssertEqual(fresh.optionAsAlt, .left, "the left Option key is Alt, the right one types characters")
        XCTAssertEqual(fresh.shell, "", "the login shell")
        XCTAssertNil(fresh.shellProgram)
        var chosen = fresh
        chosen.cursor = .bar
        chosen.cursorBlink = false
        chosen.scrollback = .unlimited
        chosen.optionAsAlt = .right
        chosen.shell = "/bin/zsh -l"
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(chosen)), chosen)
        XCTAssertEqual(chosen.shellProgram, "/bin/zsh")
    }

    func testScrollbackLimitsAndOptionKeysInGhosttysTerms() {
        XCTAssertEqual(Scrollback.automatic.limit(automatic: 123), "123")
        XCTAssertEqual(Scrollback.unlimited.limit(automatic: 123), "unlimited")
        XCTAssertEqual(OptionKeys.allCases.map(\.ghostty), ["true", "left", "right", "false"])
    }

    func testOnlyARunnableShellReplacesTheLoginShell() {
        let runtime = TerminalRuntime.shared, preferences = runtime.preferences
        defer { AppReplay.retire { runtime.preferences = preferences } }
        runtime.preferences.shell = ""
        XCTAssertNil(runtime.shellCommand)
        runtime.preferences.shell = "  /bin/sh -l "
        XCTAssertEqual(runtime.shellCommand, "/bin/sh -l")
        runtime.preferences.shell = "/nonexistent/fish"
        XCTAssertNil(runtime.shellCommand, "a missing shell falls back to the login shell")
        runtime.preferences.shell = "fish"
        XCTAssertNil(runtime.shellCommand, "only a full path: a bare name can't be checked before it runs")
    }

    /// Settings › Tabs & spaces › Startup command: a new plain local tab types it into its shell, which runs it at its first
    /// prompt (upstream HelperWorkspace typed it once the terminal was made; lost in our helper port until 0.1.6).
    func testANewLocalTabRunsTheStartupCommand() async throws {
        let app = try await TmuxWalkthrough(server: false); defer { await AppReplay.retire { await app.close() } }
        app.runtime.preferences.startupCommand = "printf 'STARTUP_%s\\n' RAN"
        app.workspace.newTab()
        let surface = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await app.wait { app.runtime.views[surface].map { TerminalTestSupport.screen(terminal: $0).contains("STARTUP_RAN") } == true }
    }

    func testColorSchemesSortByTheirBackground() {
        XCTAssertEqual(ColorSchemes.side("background = #1e1e2e\nforeground = #cdd6f4"), false, "dark")
        XCTAssertEqual(ColorSchemes.side("background = #eff1f5\nforeground = #4c4f69"), true, "light")
        XCTAssertNil(ColorSchemes.side("palette = 0=#000000"), "no background reads as either")
        XCTAssertNil(ColorSchemes.side("background = #ff0000\nforeground = #ffff00"), "a mid background reads as either")
        XCTAssertEqual(ColorSchemes.side("background = #fff"), true, "three-digit colors")
    }

    /// The app bundles its themes in one file: every theme of the checkout, its text as it is there, and nothing else. The
    /// terminal finds one by its name, as it did a file; a name in no place keeps Ghostty's diagnostic.
    func testTheBundledThemesAreOnePack() throws {
        let root = System.checkout, ghostty = root.appendingPathComponent("Vendor/Term/Resources/ghostty/themes")
        var files = try FileManager.default.contentsOfDirectory(at: ghostty, includingPropertiesForKeys: nil)
        files += ["dispatch", "dispatch-black"].map { root.appendingPathComponent("extras/ghostty/\($0)") }
        XCTAssertEqual(BundledThemes.names, Set(files.map(\.lastPathComponent)))
        for file in files {
            let text = try String(contentsOf: file, encoding: .utf8).trimmingCharacters(in: .newlines)
            XCTAssertEqual(BundledThemes.texts[file.lastPathComponent]?.trimmingCharacters(in: .newlines), text, file.lastPathComponent)
        }
        let resources = System.resources.appendingPathComponent("ghostty")
        XCTAssertFalse(FileManager.default.fileExists(atPath: resources.appendingPathComponent("themes").path), "no file per theme")
        XCTAssertTrue(FileManager.default.fileExists(atPath: resources.appendingPathComponent("shell-integration/zsh/ghostty-integration").path))
        var diagnostics: [String] = []
        let nord = Config.theme("Nord", resources: resources.path, environment: ["HOME": "/nonexistent"], diagnostics: &diagnostics)
        XCTAssertEqual(nord.map { String(decoding: $0, as: UTF8.self) }, BundledThemes.texts["Nord"])
        XCTAssertEqual(diagnostics, [])
        XCTAssertNil(Config.theme("No Such", resources: resources.path, environment: ["HOME": "/nonexistent"], diagnostics: &diagnostics))
        XCTAssertEqual(diagnostics.count, 2, "where it looked: \(diagnostics)")
        XCTAssertEqual(ThemePack(text: "").themes, [:])
        XCTAssertEqual(ThemePack(text: "[A (1)]\nx = 1\n[B]\ny = 2").themes, ["A (1)": "x = 1\n", "B": "y = 2"])
    }

    func testSchemeAuditFindsProblems() {
        let schemes = ColorSchemes(bundled: BundledThemes.texts, custom: [])
        XCTAssertNil(schemes.problems["iTerm2 Solarized Light"], "classics are left alone")
        XCTAssertNil(schemes.problems["Monokai Soda"], "a repeated color isn't marked")
        XCTAssertNil(schemes.problems["Dracula"])
        XCTAssertNil(schemes.problems["Hot Dog Stand"], "Fun schemes are left alone")
        XCTAssertEqual(Set(SchemeGroup.classics.keys).subtracting(schemes.dark + schemes.light), [], "every classic is bundled")
        let audit = { (theme: String) in SchemeAudit.problems(name: "Harbor Night", theme: theme) }
        let palette = (0...15).map { "palette = \($0)=#\($0 == 8 ? "606060" : $0 == 7 || $0 == 15 ? "e0e0e0" : "e06c75")" }.joined(separator: "\n")
        XCTAssertEqual(audit("background = #101010\nforeground = #2a2a2a\n" + palette), ["text contrast only 1.3:1"])
        XCTAssertEqual(audit("background = #101010\nforeground = #e0e0e0\npalette = 3=#1a1a10\ncursor-color = #181818"),
                       ["yellow hard to read", "cursor hard to see"])
        XCTAssertEqual(audit("palette = 1=#000000"), [], "no background: nothing to judge against")
    }

    func testSchemesHaveTheirSections() {
        let schemes = ColorSchemes(bundled: BundledThemes.texts, custom: [])
        XCTAssertEqual(Set(schemes.dark + schemes.light + schemes.either), Set(SchemeGroup.bundled.keys), "every bundled scheme placed by hand")
        XCTAssertEqual(schemes.groups["vim-vantablack"], .graphite)
        XCTAssertEqual(schemes.groups["Dracula"], .neon)
        XCTAssertEqual(schemes.groups["iTerm2 Solarized Light"], .cream)
        XCTAssertEqual(schemes.groups["GitHub Light Default"], .white)
        XCTAssertEqual(schemes.groups["Alabaster"], .offWhite)
        for name in SchemeGroup.bothSides {
            XCTAssertTrue(schemes.dark.contains(name) && schemes.light.contains(name), name)
            XCTAssertEqual(schemes.groups[name], .fun, name)
        }
        let day = { (theme: String) in ColorSchemes.group("Harbor Day", theme: theme, light: true) }
        XCTAssertEqual(day("background = #ffffff\npalette = 1=#e06c75\npalette = 2=#98c379"), .white)
        XCTAssertEqual(day("background = #f7f7f7\npalette = 1=#e06c75\npalette = 2=#98c379"), .offWhite)
        XCTAssertEqual(day("background = #fdf6e3\npalette = 1=#e06c75\npalette = 2=#98c379"), .cream)
        XCTAssertEqual(day("background = #e5e9f0\npalette = 1=#e06c75\npalette = 2=#98c379"), .mist)
        XCTAssertEqual(day("background = #ffffff\npalette = 1=#806060\npalette = 2=#608060"), .muted)
        let theirs = { (theme: String) in ColorSchemes.group("Harbor Night", theme: theme, light: false) }
        XCTAssertEqual(theirs("background = #000000\npalette = 1=#ff0000"), .oled)
        XCTAssertEqual(theirs("background = #1e2030\npalette = 1=#ff0000\npalette = 2=#00ff00"), .neon)
        XCTAssertEqual(theirs("background = #1e2030\npalette = 1=#806060\npalette = 2=#608060"), .muted)
        XCTAssertEqual(theirs("background = #24203a\npalette = 1=#e06c75\npalette = 2=#98c379"), .dusk)
        XCTAssertEqual(theirs("background = #0d1a26\npalette = 1=#e06c75\npalette = 2=#98c379"), .midnight)
        XCTAssertEqual(theirs("background = #222222\npalette = 1=#e06c75\npalette = 2=#98c379"), .graphite)
    }
}
