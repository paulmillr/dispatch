import DispatchLink
import DispatchWire
import Foundation
import XCTest
import DispatchCore

final class DispatchCoreTests: XCTestCase {
    // MARK: - Chat

    func testAgentModelMenuAndLadder() {
        XCTAssertEqual(AgentModelMenu.shortID(for: "claude-opus-5-5[1m]"), "opus-5.5[1m]")
        XCTAssertEqual(AgentModelMenu.shortID(for: "gpt-6.1-sol"), "sol-6.1")
        XCTAssertEqual(AgentModelMenu.shortID(for: "gemini-4-neon-high"), "neon-4")
        XCTAssertEqual(AgentModelMenu.label(for: "claude-sonnet-5-5"), "sonnet 5.5")
        XCTAssertEqual(AgentModelMenu.claudeModelID("Opus 5.5 · Most capable"), "claude-opus-5-5")

        let rows = [
            AgentModelMenu.Choice(number: 1, name: "claude-haiku-4-5", detail: "Fast", current: false, isDefault: false),
            AgentModelMenu.Choice(number: 2, name: "claude-sonnet-5-5", detail: "Balanced", current: true, isDefault: true),
            AgentModelMenu.Choice(number: 3, name: "claude-opus-5-5", detail: "Opus 5.5 · Most capable", current: false, isDefault: false),
            AgentModelMenu.Choice(number: 4, name: "claude-mythos-1", detail: "Security", current: false, isDefault: false),
        ]
        XCTAssertEqual(AgentModelMenu.row(for: "claude-opus-5-5", in: rows)?.number, 3)

        let ladder = ChatModelLadder(rows)
        XCTAssertNotNil(ladder)
        XCTAssertEqual(ladder?.rungs.map(\.family), ["haiku", "sonnet", "opus"])
        XCTAssertEqual(ladder?.security?.family, "mythos")
        XCTAssertEqual(ladder?.rung(reported: "claude-opus-5-5")?.description, "Most capable")
        XCTAssertTrue(ChatModelLadder.isSecurity(model: "claude-mythos-1"))
        XCTAssertNotNil(ChatModelLadder.provisional(model: "claude-opus-5-5"))
        XCTAssertEqual(ChatModelLadder.broughtDown("high", to: ["low", "medium"]), "medium")
        XCTAssertEqual(ChatModelLadder.union([["high", "low"], ["medium"]]), ["low", "medium", "high"])
    }

    func testChatFontAndQuestionPolicyAndComposerFence() {
        XCTAssertEqual(ChatFontChoice.latinModernRoman.namedFace(on: .macOS), "LMRoman10-Regular")
        XCTAssertEqual(ChatFontChoice.comicSans.namedFace(on: .iOS), "Chalkboard SE")
        XCTAssertGreaterThan(ChatFontChoice.latinModernRoman.iOSScale, 1.0)

        let selected = ChatQuestionPolicy.selecting("A, B", in: [], multiple: true)
        XCTAssertTrue(ChatQuestionPolicy.isSelected("A, B", selected: selected, usingCustom: false))
        XCTAssertFalse(ChatQuestionPolicy.isSelected("A, B", selected: selected, usingCustom: true))
        XCTAssertNil(ChatQuestionPolicy.customAnswer("a\0b", byteLimit: 64))
        XCTAssertEqual(ChatQuestionPolicy.customAnswer("ok", byteLimit: 64), "ok")

        let actions = ChatQuestionPolicy.Actions(index: 1, count: 3, answered: true, complete: false)
        XCTAssertTrue(actions.canEdit)
        XCTAssertTrue(actions.canGoBack)
        XCTAssertTrue(actions.canGoNext)
        XCTAssertFalse(actions.canSubmit)

        let fences = ComposerFence.scan("hello\n```swift\nlet x = 1\n```\nbye")
        XCTAssertEqual(fences.count, 1)
        XCTAssertEqual(fences[0].language, "swift")
        XCTAssertTrue(fences[0].contains(NSRange(location: 15, length: 5)))
    }

    func testMarkdownBlocksPolicySpokenAndSyntaxScanner() {
        let blocks = ChatMarkdownBlock.parse("# Heading\n\nHello\n\n```swift\nlet x = 1\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |")
        XCTAssertEqual(blocks.count, 4)
        XCTAssertEqual(blocks[0], ChatMarkdownBlock(kind: .heading(1), text: "Heading"))
        XCTAssertEqual(blocks[2], ChatMarkdownBlock(kind: .code("swift"), text: "let x = 1"))
        XCTAssertEqual(TextRendering.visible("a\u{200B}b"), "a⟦ZWSP⟧b")
        XCTAssertEqual(TextRendering.prefix("hello", scalars: 3), TextRendering.RichText(text: "hel", truncated: true))

        XCTAssertTrue(ChatMarkdownPolicy.isWebLink(URL(string: "https://example.com")!))
        XCTAssertFalse(ChatMarkdownPolicy.isWebLink(URL(string: "file:///etc/passwd")!))
        XCTAssertFalse(ChatMarkdownPolicy.isWebLink(URL(string: "https://user:pass@example.com")!))

        var cache = ChatTextCache<String, Int>(limit: .init(count: 2, bytes: 8))
        cache.insert(1, for: "a", source: "12345678")
        cache.insert(2, for: "big", source: "123456789")
        XCTAssertEqual(cache["a"], 1)
        XCTAssertNil(cache["big"])
        XCTAssertEqual(ChatMarkdownCacheBounds.document.count, 128)

        XCTAssertEqual(SpokenMarkdown.code(language: "swift", lines: "a\nb"), "Swift code, 2 lines.")
        XCTAssertEqual(SpokenMarkdown.code(language: "sh", lines: "ls"), "Shell command.")

        XCTAssertEqual(SyntaxScanner.language("main.swift", profile: .desktop), "swift")
        let tokens = SyntaxScanner.tokens("let x = 42", language: "swift", profile: .mobile)
        XCTAssertTrue(tokens.contains { $0.role == .keyword })
        XCTAssertTrue(tokens.contains { $0.role == .number })

        XCTAssertEqual(ToolCommandWords.systemCommand("/usr/bin/git"), "git")
        XCTAssertEqual(ToolCommandWords.parse("git status -s"), ["git", "status", "-s"])
        XCTAssertEqual(ToolCommandWords.droppingRedundantCd("cd /tmp/repo && ls", directory: "/tmp/repo"), "ls")
    }

    // MARK: - Files & Git

    func testFilesCoreFormattingFormatPreviewAndMarkdownDocument() throws {
        XCTAssertEqual(FilesFormatting.size(0), "0 B")
        XCTAssertEqual(FilesFormatting.size(1_500), "1.5 KB")
        XCTAssertEqual(FilesFormatting.preciseSize(12_340), "12.3 KB")
        XCTAssertEqual(FilesFormatting.count(1_234_567), "1,234,567")
        XCTAssertEqual(FilesFormatting.kindName("main.swift"), "Swift")
        XCTAssertEqual(FilesPath.join("/tmp/", "a.txt"), "/tmp/a.txt")
        XCTAssertEqual(FilesPath.crumbLine(root: "/Users/me/src", home: "/Users/me", host: "box"), "box: ~ / src")

        let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52,
                        0, 0, 0, 10, 0, 0, 0, 20, 8, 6])
        XCTAssertEqual(FileFormat.describe(png), "PNG image, 10 × 20, 8-bit RGBA")
        XCTAssertTrue(FileFormat.wantsTail(Data([0x50, 0x4B, 0x03, 0x04])))

        XCTAssertEqual(FilePreviewContent.kind(name: "README.md", size: 5, head: Data("hello".utf8), imageLimit: 1024), .markdown)
        XCTAssertEqual(FilePreviewContent.text(Data([0xEF, 0xBB, 0xBF, 0x61, 0x62])), "ab")
        XCTAssertTrue(FilePreviewContent.isVideo("clip.mp4"))

        let doc = FileMarkdownDocument("---\ntitle: demo\n---\n# Intro\nLine one\nline two\n## Details\nBody")
        XCTAssertEqual(doc.headings.count, 2)
        XCTAssertEqual(doc.headings[0].title, "Intro")
        XCTAssertEqual(FileMarkdownLayout.headingShare(1), 1.75)

        let matches = TextOccurrences.scan(of: "ab", in: ["abAB", "cd"], limit: 10)
        XCTAssertEqual(matches, [TextOccurrences.Match(line: 0, occurrence: 0), TextOccurrences.Match(line: 0, occurrence: 1)])

        // FilesTab Codable migration ("changes" -> .commits)
        let decodedTab = try JSONDecoder().decode(FilesTab.self, from: Data("\"changes\"".utf8))
        XCTAssertEqual(decodedTab, .commits)
        XCTAssertEqual(FilesTab.files.tabName(file: "/Users/me/notes.md", folder: nil, home: "/Users/me", branch: nil, commit: nil), "~/notes.md")
        XCTAssertTrue(ShellPathTyping.typable("/tmp/a'b", shell: "/bin/zsh"))
        XCTAssertFalse(ShellPathTyping.typable("/tmp/a'b", shell: "/usr/bin/fish"))
        XCTAssertEqual(ShellPathTyping.quoted("a'b"), "'a'\\''b'")

        let failure = HelperFailure(code: "not_found", message: "")
        XCTAssertEqual(FilesSourceFailure.map(failure, path: "/x", context: .mobile(host: "box")), .notFound("/x"))
        XCTAssertEqual(FilesSourceError(HerdrFailure("timed out"), path: "/x", host: nil), .other(code: "uncertain", message: "timed out"))
    }

    func testGitCoreGraphParsersReadCoreAndSignatures() {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let c1 = GitCommit(hash: "1111111", parents: [], subject: "init", body: "", author: "A", email: "a@b", date: now, refs: [])
        let c2 = GitCommit(hash: "2222222", parents: ["1111111"], subject: "next", body: "", author: "A", email: "a@b", date: now.addingTimeInterval(10),
                           refs: [GitRef(name: "main", kind: .branch, current: true)])
        let graph = GitGraph.layout([c2, c1], head: "2222222", uncommitted: true)
        XCTAssertEqual(graph.lanes, 1)
        XCTAssertEqual(graph.rows.count, 2)
        XCTAssertNotNil(graph.top)

        let change = GitChange(path: "src/app.swift", kind: .modified, area: .unstaged, additions: 3, deletions: 1)
        let porcelain = GitPorcelain(branch: "main", head: "2222222", changes: [change], ignored: ["build/"])
        let marks = GitMarks(porcelain)
        XCTAssertEqual(marks.mark("src/app.swift", directory: false), "M")
        XCTAssertEqual(marks.mark("build/out.o", directory: false), "!")

        let status = GitStatus(branch: "main", head: "2222222", changes: [change], loadedAt: now)
        XCTAssertEqual(GitChangesText.branch(status), "main")
        XCTAssertEqual(GitChangesText.counts(additions: 3, deletions: 1)?.plus, "+3")
        XCTAssertEqual(GitChangesText.binary(old: 1_000, new: 2_000), "binary · 1.0 KB → 2.0 KB")

        let diff = GitContent.untracked(path: "a.txt", data: Data("one\ntwo\n".utf8), size: 8)
        XCTAssertFalse(diff.binary)
        XCTAssertTrue(diff.text.contains("+one\n+two\n"))
        XCTAssertTrue(GitSourcePolicy.readsWorkingTree(change, changes: [change]))

        let check = GitSignatureCheck(verdict: .good(certified: true), kind: .ssh, signer: "dev@example.com", key: "SHA256:abc")
        XCTAssertEqual(GitSignatureExplanation.detail(check, kind: .ssh), "dev@example.com · SSH key: SHA256:abc")
    }

    // MARK: - Helper, Stats, Naming, Terminal, Themes

    func testSystemValueRoundTrip() throws {
        struct Sample: Codable, Equatable {
            let name: String
            let count: Int
            let bytes: Data
        }
        let original = Sample(name: "dispatch", count: -7, bytes: Data([1, 2, 3]))
        let value = try SystemValue.of(original)
        let roundTripped = try SystemValue(value.wire).decoded(Sample.self)
        XCTAssertEqual(roundTripped, original)
    }

    func testStatsTabNamingTerminalAndThemes() throws {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let bars = StatisticsHistory.bars([(now.addingTimeInterval(-10), 42.0)], at: now, window: 60, count: 6, hold: 30,
                                          date: \.0, value: \.1)
        XCTAssertEqual(bars.count, 6)
        XCTAssertEqual(bars[4], 42.0)

        XCTAssertEqual(TabNaming.shown("dispatch-helper", agent: "codex"), "codex")
        XCTAssertEqual(TabNaming.agent(named: ["claude-code"]), "claude")
        XCTAssertFalse(TerminalFontCatalog.bundled.isEmpty)
        XCTAssertTrue(TextContrast.lightThemes.improves(dark: false))
        XCTAssertFalse(TextContrast.lightThemes.improves(dark: true))

        XCTAssertEqual(ColorVision(bundledScheme: "GitHub Dark Colorblind"), .redGreen)
        XCTAssertEqual(SchemeGroup.title("dispatch-black"), "Dispatch")
        let parsed = TerminalTheme.parse("background = #000000\nforeground = #ffffff\n")
        XCTAssertEqual(parsed.side, false)
        XCTAssertEqual(SchemeAudit.problems(name: "Custom", theme: "background = #000000\nforeground = #111111\n").count, 1)

        let p3 = ThemeColor(displayP3Red: 1, green: 0, blue: 0)
        let encoded = try JSONEncoder().encode(p3)
        let decoded = try JSONDecoder().decode(ThemeColor.self, from: encoded)
        XCTAssertEqual(decoded, p3)
        XCTAssertNotNil(SSHConnectionID(UUID()).rawValue)
    }
}
