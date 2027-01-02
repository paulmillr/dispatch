import DispatchCore
import XCTest
@testable import DispatchApp

final class ClaudeModelMenuTests: RecordedCase {
    /// Text typed into Terminal before Chat opened is read back from the plain composer only.
    /// As Claude Code 2.1.321 and Codex 0.167 draw a long draft in a 60-column terminal.
    func testComposerTextJoinsWrappedRows() {
        let rule = String(repeating: "─", count: 60)
        let claude = "  hint\n\(rule)\n❯ the quick brown fox jumps over the lazy dog the quick\n  brown fox jumps over the lazy dog\n\(rule)\n  ⏵⏵ auto mode on (shift+tab to cycle)\n"
        XCTAssertEqual(ClaudeModelMenu.composerText(claude), "the quick brown fox jumps over the lazy dog the quick brown fox jumps over the lazy dog")
        let codex = "• Note.\n\n\n› the quick brown fox jumps over the lazy dog the quick\n  brown fox jumps over the lazy dog\n\n  Model-A high · ~/work/example\n"
        XCTAssertEqual(ClaudeModelMenu.codexComposerText(codex), "the quick brown fox jumps over the lazy dog the quick brown fox jumps over the lazy dog")
        // A framed or footed list of choices is not a wrapped draft.
        XCTAssertNil(ClaudeModelMenu.composerText("\(rule)\n❯ 1. Yes\n  2. No\n\(rule)\n  footer\n"))
        XCTAssertNil(ClaudeModelMenu.codexComposerText("› 2. Approve for me\n  3. Full Access\n\n  enter select · esc back\n"))
        // A faint tail at the cursor is a suggestion, whatever else the screen shows.
        let suggestion = "\(rule)\n❯ try fixing the build\n\(rule)\n  an unknown footer\n"
        XCTAssertEqual(ClaudeModelMenu.promptText(suggestion, column: 2, row: 1, faint: true, codex: false), "")
        XCTAssertEqual(ClaudeModelMenu.promptText(suggestion, column: 2, row: 1, faint: false, codex: false), "try fixing the build")
    }

    /// Grok Build 1.0.122's box, a long draft wrapped in it, and what takes its place or looks like it.
    func testGrokComposerTextReadsItsBox() {
        func screen(_ rows: [String], label: String = "Fixture One", above: String = "     Worked for 0.5s") -> String {
            let edge = String(repeating: "─", count: 60)
            let box = rows.map { "  │ " + $0.padding(toLength: 73, withPad: " ", startingAt: 0) + "│" }
            return ([above, "", "  ╭" + String(repeating: "─", count: 74) + "╮"] + box
                + ["  ╰\(edge) \(label) ─╯", "", "  Shift+Tab:mode  │  Ctrl+x:shortcuts", ""]).joined(separator: "\n")
        }
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(screen(["❯"])), "")
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(screen(["❯ hello there"], label: "Fixture Deep (high) · plan")), "hello there")
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(screen(["❯ the quick brown fox", "  jumps over"])), "the quick brown fox jumps over")
        XCTAssertNil(ClaudeModelMenu.grokComposerText(screen(["  the end of a long draft"])), "its beginning is out of sight")
        XCTAssertNil(ClaudeModelMenu.grokComposerText(screen(["❯ word9", "  word10", "  word11                 █"])), "nor its first row's, with a bar")
        XCTAssertNil(ClaudeModelMenu.grokComposerText(screen(["❯ Build anything"], label: "Fixture One · plan approval")))
        XCTAssertNil(ClaudeModelMenu.grokComposerText(screen(["❯ note"], label: "Fixture One · commenting L1")))
        XCTAssertNil(ClaudeModelMenu.grokComposerText(screen(["❯"], above: "  + New Agent")), "the dashboard's box")
        let own = screen(["❯"]).replacingOccurrences(of: "\n  Shift+Tab", with: "\n  work │ Fixture One │ 2% ctx\n\n  Shift+Tab")
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(own), "", "with a status line of the user's own")
        XCTAssertNil(ClaudeModelMenu.grokComposerText(own.replacingOccurrences(of: "  Shift+Tab:mode  │  Ctrl+x:shortcuts", with: "  words")))
        // Grok's suggestion for the next message, whole and for what is typed of it.
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(screen(["❯ run the tests"]), offered: 13), "")
        XCTAssertEqual(ClaudeModelMenu.grokComposerText(screen(["❯ run the tests"]), offered: 10), "run")
        XCTAssertNil(ClaudeModelMenu.grokComposerText("  ┃  ›  Fixture command\n  ┃  2 (●) Yes, proceed\n\n  2/4:select\n"))
    }

    /// Grok's minimal mode (1.0.122, 2.0.31) has no box: only what stands between its own two rows is its prompt.
    func testGrokComposerTextReadsMinimalModesPrompt() {
        func screen(_ rows: [String], status: String = "minimal · /help", facts: String = "Fixture One · 180 / 200k (0%) · ctrl+o transcript") -> String {
            (["╭────────╮", "│  Grok  │", "╰────────╯", "", "❯ an earlier message", "", "Grok fixture reply", "Worked for 0.5s", status] + rows + [facts, "", ""]).joined(separator: "\n")
        }
        func read(_ text: String, offered: Int = 0) -> String? { ClaudeModelMenu.grokComposerText(text, offered: offered) }
        XCTAssertEqual(read(screen(["❯"])), "")
        XCTAssertEqual(read(screen(["❯ hello", "", "  there"])), "hello there")
        XCTAssertEqual(read(screen(["❯ run the tests"]), offered: 13), "")
        for status in ["minimal · /fullscreen to go back · /help", "⠴ Responding… 1.4s    1.5s ⇣180", "◉ 1 command still running"] {
            XCTAssertEqual(read(screen(["❯ typed"], status: status)), "typed", status)
        }
        XCTAssertEqual(read(screen(["❯ typed"], facts: "Fixture One · always-approve · 1.3k / 200k (1%) · 1 queued · /queue · ctrl+o tr…\nwork │ 2% ctx")), "typed")
        XCTAssertNil(read(screen(["❯ word9", "  word10      █", "  word11      █"])), "longer than its room")
        XCTAssertNil(read(screen(["❯ typed"], status: "a reply's last line")), "a '❯' in the conversation")
        XCTAssertNil(read(screen(["❯ typed"], facts: "Fixture One · words")))
        XCTAssertNil(read(screen(["Waiting for plan approval", "a approve · s request changes · q quit plan"], facts: "")))
    }

    func testComposerTextReadsOnlyTheComposer() {
        let empty = "Claude Code v2.1.287\n──── design ─\n❯ \n───\n  ⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent\n"
        XCTAssertEqual(ClaudeModelMenu.composerText(empty), "")
        XCTAssertEqual(ClaudeModelMenu.composerText(empty.replacingOccurrences(of: "❯ ", with: "❯ hello there  ")), "hello there")
        XCTAssertEqual(ClaudeModelMenu.composerText(empty.replacingOccurrences(of: "❯ ", with: "❯ привет")), "привет")
        // Captured from 2.1.285: a no-break space after the marker, and no shortcut hint while typing.
        let typing = "Claude Code v2.1.285\n───\n❯\u{a0}thinking hello \n───\n  ⏸ manual mode on\n"
        XCTAssertEqual(ClaudeModelMenu.composerText(typing), "thinking hello")
        XCTAssertEqual(ClaudeModelMenu.composerText(empty.replacingOccurrences(of: "❯ \n", with: "❯ first\n  second\n")), "first second")
        for other in [empty.replacingOccurrences(of: "❯ ", with: "❯hello"),
                      empty.replacingOccurrences(of: "───\n  ⏵⏵", with: "───\n❯ 1. Yes\n  ⏵⏵"),
                      empty + "───\n Do you want to proceed?\n",
                      empty.replacingOccurrences(of: "──── design ─", with: "")] {
            XCTAssertNil(ClaudeModelMenu.composerText(other), other)
        }
    }

    /// Codex 0.166's prompt line, as its TUI drew it (folder and model replaced): typed text moves to Chat only from it.
    func testCodexComposerTextReadsOnlyThePromptAboveItsFooter() {
        let empty = "  >_ OpenAI Codex (v0.166.0)\n     ~/work/example\n\n\n› Ask Codex to do anything\n\n  Model-A high · ~/work/example · ← for agents\n"
        // The placeholder is faint: removed at the cursor (column 2 of row 4) it leaves an empty prompt.
        XCTAssertEqual(ClaudeModelMenu.promptText(empty, column: 2, row: 4, faint: true, codex: true), "")
        XCTAssertEqual(ClaudeModelMenu.codexComposerText(empty.replacingOccurrences(of: "Ask Codex to do anything", with: "fix the build")),
                       "fix the build")
        // The slash popup, a menu and a running turn are not the bare prompt.
        let popup = "› /\n\n  /model         choose what model and reasoning effort to use\n  /fast          2x speed\n"
        XCTAssertNil(ClaudeModelMenu.codexComposerText(popup))
        let menu = "  Update Model Permissions\n\n› 2. Approve for me (current)  Only ask\n  3. Full Access\n  4. Read Only\n\n  enter select · esc back\n"
        XCTAssertNil(ClaudeModelMenu.codexComposerText(menu))
        XCTAssertNil(ClaudeModelMenu.codexComposerText(empty.replacingOccurrences(of: "›", with: "›x")))
    }

    func testCustomEffortChoicePreservesExplicitValue() {
        XCTAssertEqual(AgentModelMenu.Choice(number: 0, name: "Future", detail: "", current: false, isDefault: false, effortValue: "future").effort, "future")
    }
}
