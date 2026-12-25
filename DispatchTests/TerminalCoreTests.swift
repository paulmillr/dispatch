import XCTest
@_spi(Test) import Term

/// Regression sequences from Ghostty 1.4, exercised through the Swift stream and surface.
final class TerminalCoreTests: XCTestCase {
    private func surface(_ options: TerminalOptions = TerminalOptions(cols: 20, rows: 10)) -> Surface {
        Surface(terminal: Terminal(options), options: HandlerOptions(),
                size: RenderSize(screen: (options.cols * 10, options.rows * 20), cell: (10, 20)),
                now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
    }

    private func feed(_ s: Surface, _ text: String) { feed(s, Array(text.utf8)) }
    private func feed(_ s: Surface, _ bytes: [UInt8]) { bytes.withUnsafeBufferPointer { s.feed($0) } }
    private func reply(_ s: Surface) -> [UInt8] {
        var result: [UInt8] = []
        s.drain(reply: { result += $0 }, event: { _ in })
        return result
    }
    private func cursor(_ s: Surface) -> Cursor { s.terminal.view.primary.view.cursor }

    func testPasteProtectionRejectsBothLineEndingsBeforeWriting() throws {
        let s = surface()
        for text in ["a\rb", "a\nb", "a\r\nb", "\u{1B}[201~"] {
            let c = ClipboardCompletion(contents: [ClipboardContent(mime: Array("text/plain".utf8), data: Array(text.utf8))])
            XCTAssertThrowsError(try s.completeClipboard(.paste(.standard), c))
            XCTAssertEqual(reply(s), [])
        }
        feed(s, "\u{1B}[?2004h")
        let c = ClipboardCompletion(contents: [ClipboardContent(mime: Array("text/plain".utf8), data: Array("a\rb\nc".utf8))])
        try s.completeClipboard(.paste(.standard), c)
        XCTAssertEqual(reply(s), Array("\u{1B}[200~a\rb\nc\u{1B}[201~".utf8))
        let end = ClipboardCompletion(contents: [ClipboardContent(mime: Array("text/plain".utf8), data: Array("\u{1B}[201~".utf8))])
        XCTAssertThrowsError(try s.completeClipboard(.paste(.standard), end))
        XCTAssertEqual(reply(s), [])
        feed(s, "\u{1B}[?2004l")
        var approved = c; approved.confirmed = true
        try s.completeClipboard(.paste(.standard), approved)
        XCTAssertEqual(reply(s), Array("a\rb\rc".utf8))
    }

    func testReleasingShiftStopsHoveringALinkInAMouseReportingProgram() {
        let s = surface()
        feed(s, "\u{1b}[?1000h\u{1b}]8;;https://example.com\u{1b}\\link\u{1b}]8;;\u{1b}\\")
        s.mousePos(x: 5, y: 10, mods: [.shift, .super])
        XCTAssertEqual(s.drawLinks(), Set(0..<4))
        _ = s.key(.release, keycode: 56, mods: .super, consumed: [], composing: false, unshifted: 0, text: [])
        XCTAssertTrue(s.drawLinks().isEmpty)
        _ = s.key(.press, keycode: 56, mods: [.shift, .super], consumed: [], composing: false, unshifted: 0, text: [])
        XCTAssertEqual(s.drawLinks(), Set(0..<4))
    }

    func testLegacyKeyboardPreservesUnicodeAndModifyOtherKeys() {
        var e = KeyEvent(), o = KeyOptions()
        e.mods = .alt; o.altEscPrefix = true; o.optionAsAlt = .true
        for (text, cp): (String, UInt32) in [("é", 0xE9), ("界", 0x754C), ("😀", 0x1F600)] {
            e.utf8 = Array(text.utf8); e.unshiftedCodepoint = cp
            XCTAssertEqual(e.encode(o), [0x1B] + Array(text.utf8))
            e.utf8 = []
            XCTAssertEqual(e.encode(o), [0x1B] + Array(text.utf8))
        }
        e.utf8 = Array("é".utf8); e.unshiftedCodepoint = 0
        XCTAssertEqual(e.encode(o), [0x1B] + Array("é".utf8))
        e = KeyEvent(); e.key = .keyA; e.mods = .ctrl; e.utf8 = Array("a".utf8)
        o = KeyOptions()
        XCTAssertEqual(e.encode(o), [1])
        o.modifyOtherKeys2 = true
        XCTAssertEqual(e.encode(o), Array("\u{1B}[27;5;97~".utf8))
    }

    func testMouse1005EncodesTheButtonAsUTF8() {
        let t = Terminal(TerminalOptions(cols: 20, rows: 10))
        var o = MouseOptions(t, size: RenderSize(screen: (200, 200), cell: (10, 20)))
        o.event = .normal; o.format = .utf8
        var last: (x: Int, y: Int)?
        let e = MouseEvent(action: .press, button: .eight, mods: [], x: 1, y: 1)
        XCTAssertEqual(e.encode(o, lastCell: &last), [0x1B, 0x5B, 0x4D, 0xC2, 0xA0, 33, 33])
    }

    func testCommandEndPreservesAnOmittedExitStatus() {
        let s = surface()
        for (suffix, expected) in [("", nil), (";0", 0), (";7", 7)] as [(String, UInt8?)] {
            feed(s, "\u{1B}]133;D\(suffix)\u{7}")
            var statuses: [UInt8?] = []
            s.takeMessages { if case .stopCommand(let status) = $0 { statuses.append(status) } }
            XCTAssertEqual(statuses, [expected])
        }
    }

    func testInitialPixelSizeComesFromTheCellsUnlessSupplied() {
        var options = TerminalOptions(cols: 20, rows: 10)
        let initial = surface(options).terminal.view
        XCTAssertEqual(initial.widthPx, 200)
        XCTAssertEqual(initial.heightPx, 200)
        options.widthPx = 320
        options.heightPx = 240
        let supplied = surface(options).terminal.view
        XCTAssertEqual(supplied.widthPx, 320)
        XCTAssertEqual(supplied.heightPx, 240)
    }

    func testReportsKeepModeNumbersAndRespectOrigin() {
        let s = surface()
        feed(s, "\u{1B}[?40000$p\u{1B}[1$p\u{1B}[4$p\u{1B}[19t")
        XCTAssertEqual(reply(s), Array("\u{1B}[?40000;0$y\u{1B}[1;4$y\u{1B}[4;2$y\u{1B}[9;10;20t".utf8))
        feed(s, "\u{1B}[3;8r\u{1B}[?6h\u{1B}[2;4H\u{1B}[?6n\u{1B}[6n")
        XCTAssertEqual(reply(s), Array("\u{1B}[?2;4;1R\u{1B}[2;4R".utf8))
    }

    func testSoftResetPreservesContentsAndUnrelatedState() {
        let s = surface()
        feed(s, "hello\u{1B}[9G\u{1B}[g\u{1B}]4;1;#123456\u{07}\u{1B}]10;#123456\u{07}")
        XCTAssertFalse(s.terminal.view.tabstops[8])
        feed(s, "\u{1B}[?2004h\u{1B}[?6h\u{1B}[4h\u{1B}[1m\u{1B}[2;4H\u{1B}7\u{1B}[!p")
        XCTAssertEqual((cursor(s).x), 3); XCTAssertEqual(cursor(s).y, 1)
        XCTAssertFalse(cursor(s).style.flags.bold)
        XCTAssertFalse(s.terminal.view.modes.get(Mode("origin")))
        XCTAssertFalse(s.terminal.view.modes.get(Mode("insert")))
        XCTAssertTrue(s.terminal.view.modes.get(Mode("bracketed_paste")))
        XCTAssertFalse(s.terminal.view.colors.palette.mask[1])
        XCTAssertNotNil(s.terminal.view.colors.foreground.override)
        XCTAssertFalse(s.terminal.view.tabstops[8])
        XCTAssertTrue(String(decoding: s.readText(.active), as: UTF8.self).hasPrefix("hello"))
        feed(s, "\u{1B}8")
        XCTAssertEqual(cursor(s).x, 0); XCTAssertEqual(cursor(s).y, 0)
        feed(s, "\u{1B}]4;1;#123456\u{07}\u{1B}c")
        XCTAssertFalse(s.terminal.view.colors.palette.mask[1])
    }

    func testCancelledStringsNeverApplyAndParserRecoversAcrossChunks() {
        for split in [false, true] {
            for cancel: UInt8 in [0x18, 0x1A] {
                let s = surface()
                let bytes = Array("\u{1B}]2;cancelled".utf8) + [cancel]
                    + Array("\u{1B}]52;c;Zm9v".utf8) + [cancel]
                    + Array("\u{1B}_Ga=q,i=123,s=1,v=1,f=24;AAAA".utf8) + [cancel]
                if split { for byte in bytes { feed(s, [byte]) } } else { feed(s, bytes) }
                XCTAssertEqual(s.terminal.view.title, [])
                XCTAssertEqual(reply(s), [])
                var clipboardWrites = 0
                s.takeMessages { if case .clipboardWrite = $0 { clipboardWrites += 1 } }
                XCTAssertEqual(clipboardWrites, 0)
                feed(s, "\u{1B}]2;valid\u{07}\u{1B}_Ga=q,i=124,s=1,v=1,f=24;AAAA\u{1B}\\")
                XCTAssertEqual(s.terminal.view.title, Array("valid".utf8))
                XCTAssertEqual(reply(s), Array("\u{1B}_Gi=124;OK\u{1B}\\".utf8))
            }
        }
    }

    func testCursorBackwardStopsAtMarginUnlessAlreadyOutside() {
        let s = surface()
        feed(s, "\u{1B}[?69h\u{1B}[5;15s\u{1B}[1;5H\u{1B}[D\u{08}")
        XCTAssertEqual(cursor(s).x, 4)
        feed(s, "\u{1B}[1;3H\u{1B}[99D")
        XCTAssertEqual(cursor(s).x, 0)
    }

    func testClearingScrollbackRebuildsCursorReferencesAfterPruning() throws {
        var options = TerminalOptions(cols: 10, rows: 3)
        options.maxScrollbackBytes = nil; options.maxScrollbackLines = 0
        let s = surface(options), screen = s.terminal.view.primary
        let rows = Int(try XCTUnwrap(screen.pageChain.first).capacity.rows)
        feed(s, String(repeating: "x\r\n", count: rows + 1) + "x")
        XCTAssertGreaterThan(screen.pageChain.count, 1)
        feed(s, "\u{1B}[H\u{1B}[1m\u{1B}]8;;https://example.com\u{1B}\\\u{1B}[22JY")
        let p = try XCTUnwrap(screen.pin(.active, x: 0, y: 0)), cell = p.page.cell(p.cell)
        XCTAssertEqual(cell.codepoint, 89)
        XCTAssertTrue(p.page.style(cell.styleID).flags.bold)
        let link = try XCTUnwrap(p.page.hyperlink(p.cell))
        XCTAssertEqual(p.page.link(id: link).uri, Array("https://example.com".utf8))
    }

    /// Widening moves a page's rows into the free rows of the one before it. When that one's link table fills up midway,
    /// the cursor on a row already moved goes with it: left behind, it wrote to the freed page.
    func testWideningKeepsTheCursorWhenThePreviousPageRunsOutOfLinkSpace() throws {
        let s = surface(TerminalOptions(cols: 209, rows: 30)), screen = s.terminal.view.primary
        // Without wraparound rows keep their pages. The first page keeps free rows once its history is cleared.
        feed(s, "\u{1B}[?7l" + String(repeating: "x\r\n", count: Int(try XCTUnwrap(screen.pageChain.first).capacity.rows) - 10))
        s.terminal.resize(cols: 103, rows: 30)
        feed(s, String(repeating: "x\r\n", count: 24) + "\u{1B}[3J")
        XCTAssertEqual(screen.pageChain.map(\.size.rows), [15, 15])
        for y in 20..<30 { feed(s, "\u{1B}[\(y);1H\u{1B}]8;;https://example.com/\(y)\u{1B}\\link\u{1B}]8;;\u{1B}\\") }
        feed(s, "\u{1B}[18;4Hhere")
        s.terminal.resize(cols: 209, rows: 30)
        XCTAssertEqual(cursor(s).x, 7)
        XCTAssertEqual(cursor(s).y, 17)
        feed(s, "!")
        let rows = String(decoding: s.readPrimaryText(), as: UTF8.self).split(separator: "\n", omittingEmptySubsequences: false)
        XCTAssertEqual(rows[17], "x  here!")
    }

    func testShrinkingBlankRowsBalancesTheCursorStyleAndLink() throws {
        let s = surface()
        feed(s, "\u{1B}[31m\u{1B}]8;id=example;https://example.com\u{1B}\\hello")
        let screen = s.terminal.view.primary
        let before = try XCTUnwrap(screen.pin(.active, x: 0, y: 0)).page.state
        s.terminal.resize(cols: 20, rows: 5)
        let after = try XCTUnwrap(screen.pin(.active, x: 0, y: 0)).page.state
        XCTAssertGreaterThan(before.styles.refs, 0)
        XCTAssertGreaterThan(before.links.refs, 0)
        XCTAssertEqual(after.styles.refs, before.styles.refs)
        XCTAssertEqual(after.links.refs, before.links.refs)
    }

    func testSingleRowScrollingKeepsCursorStyleAndHyperlink() throws {
        var options = TerminalOptions(cols: 3, rows: 1)
        options.maxScrollbackBytes = nil; options.maxScrollbackLines = 0
        let s = surface(options), screen = s.terminal.view.primary
        feed(s, "\u{1B}[1m\u{1B}]8;;https://example.com\u{1B}\\" + String(repeating: "a", count: 103))
        s.terminal.resize(cols: 80, rows: 1)
        let x = cursor(s).x
        let before = try XCTUnwrap(screen.pin(.active, x: x, y: 0))
        let scrolls = Int(before.page.capacity.rows) - before.page.state.rows + 1
        feed(s, String(repeating: "\n", count: scrolls) + "Y")
        let p = try XCTUnwrap(screen.pin(.active, x: x, y: 0)), cell = p.page.cell(p.cell)
        XCTAssertEqual(cell.codepoint, 89)
        XCTAssertTrue(p.page.style(cell.styleID).flags.bold)
        let link = try XCTUnwrap(p.page.hyperlink(p.cell))
        XCTAssertEqual(p.page.link(id: link).uri, Array("https://example.com".utf8))
    }
}

/// Term.Regex against Oniguruma, the engine Ghostty's link regexes are written for. The expected spans in
/// `TermRegexCases` are Oniguruma 6.9.9's own answers (the version Ghostty pins), not this matcher's.
final class TermRegexTests: XCTestCase {
    private func cps(_ s: String) -> [UInt32] { s.unicodeScalars.map(\.value) }

    @MainActor
    func testWrappedURLOnRenderThread() async throws {
        let thread = Thread {
            let s = Surface(terminal: Terminal(TerminalOptions(cols: 100, rows: 45)), options: HandlerOptions(),
                            size: RenderSize(screen: (1000, 900), cell: (10, 20)),
                            now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
            let url = "https://example.com/" + String(repeating: "a", count: 1510)
            Array(url.utf8).withUnsafeBufferPointer { s.feed($0) }
            s.mousePos(x: 5, y: 10, mods: .super)
            XCTAssertEqual(s.drawLinks(), Set(0..<url.utf8.count))
        }
        thread.stackSize = 512 * 1024
        thread.start()
        try await TestSupport.eventually { thread.isFinished }
    }

    func testLongSequencesAndBacktracking() throws {
        let run = String(repeating: "a", count: 8192)
        for pattern in ["a+ab", "a+?ab", "(?:aa|a)+ab", "(?=a+b)a+b", "a{8192}b", run + "b"] {
            let regex = try XCTUnwrap(Regex(pattern))
            XCTAssertEqual(regex.search(cps(run + "b")), 0..<8193)
        }
    }

    func testLookbehindWidths() throws {
        for pattern in ["(?<!a{65536})b", "(?<!(?:ab){32768})b", "(?<=a{65535}b)c",
                        "(?<=xa{1,65536})b", "(?<=a{65536}|b)c", "(?<=a{65536,})b",
                        "(?<=^a{1,65536})b", "(?<=(a){1,65536})b", "(?<=(?:a|bc){32768})b"] {
            XCTAssertNil(Regex(pattern), pattern)
            XCTAssertNotNil(Regex.validate(pattern), pattern)
        }
        for pattern in ["(?<!a{65535})b", "(?<=é{65535})b", "(?<=(?:ab){32767}c)d",
                        "(?<!a{1,65536})b", "(?<=a{65535,})b", "(?<=a*)b"] {
            XCTAssertNil(Regex.validate(pattern), pattern)
        }
        let huge = String(repeating: "(?:", count: 5) + "a" + String(repeating: "){100000}", count: 5)
        XCTAssertNotNil(Regex.validate("(?<=" + huge + ")b"))
        XCTAssertNotNil(Regex.validate("(?<=" + huge + "a)b"))
        let limit = try XCTUnwrap(Regex("(?<=a{65535})b"))
        XCTAssertEqual(limit.search(cps(String(repeating: "a", count: 65535) + "b"), from: 65535), 65535..<65536)
        // 6.9.9 splits top-level alternatives when the later arms are fixed.
        XCTAssertNotNil(Regex.validate("(?<=xa{65535,}|b)c"))
        XCTAssertNotNil(Regex.validate("(?<=xa{65535,}|^)c"))
        XCTAssertNil(Regex.validate("(?<=xa{65535,}|)c"))
        XCTAssertNil(Regex.validate("(?<=b|xa{65535,})c"))
        for empty in ["", "a{0}"] {
            XCTAssertNotNil(Regex.validate("(?<=xa{65535,}|(" + empty + "))c"))
            XCTAssertNil(Regex.validate("(?<=xa{65535,}|(?:" + empty + "))c"))
        }
        // A nested choice gets its own leading reduction only after a split.
        XCTAssertNotNil(Regex.validate("(?<=(?:a{1,65536}|b)|c)d"))
        XCTAssertNotNil(Regex.validate("(?<=(?:xa{65535,}|b)|c)d"))
        XCTAssertNil(Regex.validate("(?<=xa{65535,}|(?:a{1,65536}|b))d"))
    }

    func testLookbehindPreservesLongDistancesInUnboundedAlternatives() throws {
        // The unbounded second arm allows a longer fixed arm. Search still needs its exact width.
        for (body, length) in [("^a{65537}|y+b", 65_537), ("^aa{65536}|y+b", 65_537),
                               ("^(?:aaaaaaaa){8193}|y+b", 65_544)] {
            let text = cps(String(repeating: "a", count: length) + "x")
            for (sign, expected) in [("=", length..<text.count), ("!", nil)] {
                let regex = try XCTUnwrap(Regex("(?<" + sign + body + ")x"))
                let result = regex.searchForTest(text, from: length, retryLimit: 100_000)
                XCTAssertFalse(result.exhausted, body)
                XCTAssertEqual(result.match, expected, body)
            }
        }
    }

    func testLookbehindReducesNestedRepeatsBeforeMeasuringWidths() throws {
        for prefix in ["(?:a?)*", "(?:a*)+", "(?:a??)*?", "(?:a{0,1}){0,}"] {
            let pattern = "(?<=" + prefix + "(?:a|b){1,65536})z"
            XCTAssertNotNil(Regex.validate(pattern), pattern)
            XCTAssertNil(Regex(pattern), pattern)
        }
        for body in ["(?:a?)?b{1,65535}", "(?:a?)?b{1,65536}", "(?:a*)*?(?:a|b){1,65536}",
                     "(?:a?)+?(?:a|b){1,65536}", "(a?)*(?:a|b){1,65536}"] {
            let pattern = "(?<=" + body + ")z"
            XCTAssertNil(Regex.validate(pattern), pattern)
            XCTAssertEqual(try XCTUnwrap(Regex(pattern)).search(cps("bz")), 1..<2, pattern)
        }
        // (?:a+)+ reduces to a+, so this negative assertion now finishes within the budget.
        let reduced = try XCTUnwrap(Regex("(?<!(?:a+)+b)c"))
        let result = reduced.searchForTest(cps(String(repeating: "a", count: 30) + "c"), retryLimit: 500)
        XCTAssertFalse(result.exhausted)
        XCTAssertEqual(result.match, 30..<31)
    }

    func testLookbehindOnlyTriesPlausibleStarts() throws {
        let rx = try XCTUnwrap(Regex(#"(?<=^|[\s(])foo"#))
        let result = rx.searchForTest(cps(String(repeating: "a", count: 257) + " foo"), retryLimit: 100_000)
        XCTAssertFalse(result.exhausted)
        XCTAssertEqual(result.match, 258..<261)
    }

    func testLookbehindMeasuresTunedAtoms() throws {
        // Equal decoded text does not imply one literal token in Oniguruma.
        for body in [#"a\n"#, #"a\t"#, #"a\r"#, "a(?:b)", "a{1}b", "a{101}", "é{51}", "[a]{2}"] {
            XCTAssertNotNil(Regex.validate("(?<=(?:" + body + "){1,65536})z"), body)
        }
        for body in ["a\n", #"a\."#, "ab", "ab{1}", "a{100}", "é{50}"] {
            XCTAssertNil(Regex.validate("(?<=(?:" + body + "){1,65536})z"), body)
        }
        for (body, text) in [("a+b{1,65535}", "abz"), ("(?:a{2}){1,65536}", "aaz"),
                             ("[ac]+b{1,65535}", "cbz"), ("a+b{1,65535}", "aaabbz")] {
            let regex = try XCTUnwrap(Regex("(?<=" + body + ")z"), body)
            XCTAssertEqual(regex.search(cps(text)), (text.count - 1)..<text.count, body)
        }
        for body in ["a+a{1,65535}", "a+?b{1,65535}", "[ab]+b{1,65535}", "a{2,}b{1,65535}"] {
            XCTAssertNotNil(Regex.validate("(?<=" + body + ")z"), body)
        }
    }

    func testSparseLookbehindDoesNotSpendBudgetOnImpossibleWidths() throws {
        let disjoint = try XCTUnwrap(Regex("(?<=a+b)z"))
        XCTAssertEqual(disjoint.search(cps(String(repeating: "x", count: 900) + "abz")), 902..<903)
        for body in ["a.*x|a", "a.{1,100}:|a"] {
            let mixed = try XCTUnwrap(Regex("(?<=" + body + ")b"))
            XCTAssertEqual(mixed.search(cps(String(repeating: "a", count: 100) + "b")), 100..<101, body)
        }
        let short = String(repeating: "a", count: 400) + "xz"
        let long = String(repeating: "y", count: 500) + "z"
        for body in ["x|y{500}", "y{500}|x", "(?:x|y{500})|w"] {
            for (text, expected) in [(short, 401..<402), (long, 500..<501)] {
                let positive = try XCTUnwrap(Regex("(?<=" + body + ")z"))
                let negative = try XCTUnwrap(Regex("(?<!" + body + ")z"))
                XCTAssertEqual(positive.search(cps(text)), expected, body)
                let miss = negative.searchForTest(cps(text), retryLimit: 100_000)
                XCTAssertNil(miss.match, body)
                XCTAssertFalse(miss.exhausted, body)
                XCTAssertEqual(negative.search(cps("az")), 1..<2, body)
            }
        }
    }

    func testRepeatAndAssertionBacktracking() throws {
        for (pattern, text, expected) in [
            ("a{1,5}ab", "aaaab", 0..<5),
            ("(a|ab)+c", "abac", 0..<4),
            ("(ab|a)+?bc", "aabc", 0..<4),
            ("(?=(?<!x)a+b)a+ab", "aaaab", 0..<5),
            ("(?<=a|bc)z", "bcz", 2..<3),
            ("(?<=a$)\\n", "a\n", 1..<2),
            ("(?<=é{2})b", "ééb", 2..<3),
            ("(?<=ab{1,3})x", "abbbx", 4..<5)
        ] {
            XCTAssertEqual(try XCTUnwrap(Regex(pattern)).search(cps(text)), expected, pattern)
        }
    }

    /// Empty-loop exits (Oniguruma's OP_EMPTY_CHECK_END), lookbehind from a later start, line anchors, `.` and the
    /// Unicode shorthands give Oniguruma's match.
    func testMatchesOniguruma() throws {
        for (pattern, text, from, expected) in TermRegexCases.oniguruma {
            let regex = try XCTUnwrap(Regex(pattern), "\(pattern): \(Regex.validate(pattern) ?? "")")
            let result = regex.searchForTest(cps(text), from: from, retryLimit: 100_000)
            XCTAssertFalse(result.exhausted, "\(pattern) on \(text.debugDescription) from \(from)")
            XCTAssertEqual(result.match, expected, "\(pattern) on \(text.debugDescription) from \(from)")
        }
    }

    /// Running out of retries inside a negative lookaround, a loop or an alternation gives up. Before, the failed
    /// lookaround could read as a pass, or the loop fall through to what follows it, and give a false match.
    func testRetryBudgetGivesUpWithoutAMatch() throws {
        for (pattern, text, limit) in TermRegexCases.pathological {
            let result = try XCTUnwrap(Regex(pattern)).searchForTest(cps(text), retryLimit: limit)
            XCTAssertNil(result.match, pattern)
            XCTAssertTrue(result.exhausted, pattern)
        }
    }

    /// Syntax outside the subset is refused with a reason, rather than read as literals or run with semantics that
    /// differ from Oniguruma's. The URL pattern is inside it.
    func testPatternsOutsideTheSubsetAreRefusedWithAReason() {
        for pattern in TermRegexCases.refused {
            XCTAssertNil(Regex(pattern), pattern)
            XCTAssertNotNil(Regex.validate(pattern), pattern)
        }
        XCTAssertNil(Regex.validate(urlRegex))
    }
}

private enum TermRegexCases {
    /// Oniguruma 6.9.9's own answers (the version Ghostty pins; UTF-8, ONIG_OPTION_NONE): pattern, text,
    /// search start and the match as code point offsets (nil: no match).
    static let oniguruma: [(String, String, Int, Range<Int>?)] = [
        ("(|a)*", "aa", 0, 0..<0),
        ("(|a)*", "ba", 0, 0..<0),
        ("(a|)*", "aa", 0, 0..<2),
        ("(a|)*", "ba", 0, 0..<0),
        ("(a*?)*", "aa", 0, 0..<0),
        ("(a?)*", "aa", 0, 0..<2),
        ("(a?)*", "", 0, 0..<0),
        ("(?:|a)*a", "aa", 0, 0..<1),
        ("(?:|a){0,3}a", "aa", 0, 0..<1),
        ("(?:a*?){1,3}a", "aa", 0, 0..<1),
        ("(?:\\bb?){1,2}", "ba", 0, 0..<1),
        ("(?:\\bb?){1,2}", "b", 0, 0..<1),
        ("(?:\\bb?){1,2}", "ab", 0, 0..<0),
        ("(?:\\bb?){0,2}", "ba", 0, 0..<1),
        ("(?:\\bb?){0,2}", "b", 0, 0..<1),
        ("(?:\\bb?){1,2}a", "ba", 0, 0..<2),
        ("(?:\\bb?){1,2}a", "ab", 0, 0..<1),
        ("(?:\\bb?)+a", "ba", 0, 0..<2),
        ("(?:\\bb?)+a", "a", 0, 0..<1),
        ("(?:\\b(?:|b)){1,2}", "b", 0, 0..<0),
        ("(?:\\b(?:|b)){1,2}", "ba", 0, 0..<0),
        ("(?:(?<=a)b||a){1,2}(?:b|c)", "abc", 0, 0..<3),
        ("(?:(?<=a)b||a){1,2}?(?:b|c)", "abc", 0, 0..<2),
        ("(?<=a)b", "ab", 0, 1..<2),
        ("(?<=a)b", "ab", 1, 1..<2),
        ("(?<=a)b", "bb", 1, nil),
        ("(?<!a)b", "ab", 0, nil),
        ("(?<!a)b", "ab", 1, nil),
        ("(?<!a)b", "cb", 1, 1..<2),
        ("(?<=\\$\\d*)a", "$123a", 0, 4..<5),
        ("(?<=\\$\\d*)a", "$a", 0, 1..<2),
        ("(?<=\\$\\d*)a", "123a", 0, nil),
        ("(?<!\\$\\d*)a", "$123a", 0, nil),
        ("(?<!\\$\\d*)a", "$a", 0, nil),
        ("(?<!\\$\\d*)a", "123a", 0, 3..<4),
        ("(?<=^|[\\s(])foo", "foo", 0, 0..<3),
        ("(?<=^|[\\s(])foo", " foo", 0, 1..<4),
        ("(?<=^|[\\s(])foo", "(foo", 0, 1..<4),
        ("(?<=^|[\\s(])foo", "afoo", 0, nil),
        ("(?<=^|[\\s(])foo", "a\u{A}foo", 0, 2..<5),
        ("^a", "a", 0, 0..<1),
        ("^a", "\u{A}a", 0, 1..<2),
        ("^a", "\u{A}a", 1, 1..<2),
        ("^a", "a\u{A}a", 1, 2..<3),
        ("^a", "a\u{A}", 1, nil),
        ("^", "", 0, 0..<0),
        ("^", "\u{A}", 0, 0..<0),
        ("^", "\u{A}", 1, nil),
        ("^", "a\u{A}", 0, 0..<0),
        ("^", "a\u{A}", 1, nil),
        ("^", "a\u{A}", 2, nil),
        ("^", "\u{A}a", 1, 1..<1),
        ("$", "", 0, 0..<0),
        ("$", "\u{A}", 0, 0..<0),
        ("$", "\u{A}", 1, 1..<1),
        ("$", "a\u{A}", 0, 1..<1),
        ("$", "a\u{A}", 1, 1..<1),
        ("$", "a\u{A}", 2, 2..<2),
        ("$", "a\u{D}\u{A}b", 0, 2..<2),
        (".", "a", 0, 0..<1),
        (".", "\u{A}", 0, nil),
        (".", "\u{A}a", 0, 1..<2),
        (".+", "a\u{A}b", 0, 0..<1),
        (".+", "a\u{D}\u{A}b", 0, 0..<2),
        (".+", "\u{1F680}\u{301}\u{4E2D}", 0, 0..<3),
        ("\\b\\w+\\b", "a-b", 0, 0..<1),
        ("\\b\\w+\\b", "\u{3B1}\u{3B2} \u{4E2D}", 0, 0..<2),
        ("\\b\\w+\\b", "a\u{301}b", 0, 0..<3),
        ("\\b\\w+\\b", "", 0, nil),
        ("\\B\\w+\\B", "a_b", 0, 1..<2),
        ("\\B\\w+\\B", "ab", 0, nil),
        ("\\B\\w+\\B", "a\u{301}b", 0, 1..<2),
        ("\\B\\w+\\B", "", 0, nil),
        ("\\w", "\u{897}", 0, nil),
        ("\\w", "\u{1C89}", 0, nil),
        ("\\w", "\u{1E5D0}", 0, nil),
        ("\\W", "\u{897}", 0, 0..<1),
        ("\\s", "\u{9}", 0, 0..<1),
        ("\\s", "\u{A}", 0, 0..<1),
        ("\\s", "\u{B}", 0, 0..<1),
        ("\\s", "\u{C}", 0, 0..<1),
        ("\\s", "\u{D}", 0, 0..<1),
        ("\\s", " ", 0, 0..<1),
        ("\\s", "\u{85}", 0, 0..<1),
        ("\\s", "\u{A0}", 0, 0..<1),
        ("\\s", "\u{1680}", 0, 0..<1),
        ("\\s", "\u{2000}", 0, 0..<1),
        ("\\s", "\u{2001}", 0, 0..<1),
        ("\\s", "\u{2002}", 0, 0..<1),
        ("\\s", "\u{2003}", 0, 0..<1),
        ("\\s", "\u{2004}", 0, 0..<1),
        ("\\s", "\u{2005}", 0, 0..<1),
        ("\\s", "\u{2006}", 0, 0..<1),
        ("\\s", "\u{2007}", 0, 0..<1),
        ("\\s", "\u{2008}", 0, 0..<1),
        ("\\s", "\u{2009}", 0, 0..<1),
        ("\\s", "\u{200A}", 0, 0..<1),
        ("\\s", "\u{2028}", 0, 0..<1),
        ("\\s", "\u{2029}", 0, 0..<1),
        ("\\s", "\u{202F}", 0, 0..<1),
        ("\\s", "\u{205F}", 0, 0..<1),
        ("\\s", "\u{3000}", 0, 0..<1),
        ("\\s", "\u{200B}", 0, nil),
        ("\\s", "\u{FEFF}", 0, nil),
        ("\\s", "x", 0, nil),
        ("\\s+", "x\u{9}\u{A}\u{B}\u{C}\u{D} \u{85}\u{A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}y", 0, 1..<26),
        ("\\S+", "  hello\u{3000}world", 0, 2..<7),
        ("\\W+", "abc---\u{1F680}def", 0, 3..<7),
        ("\\D+", "123abc\u{661}\u{662}\u{663}def", 0, 3..<6),
        ("[\\s\\d]+", " \u{A0}\u{661}\u{662}3\u{3000}a", 0, 0..<6),
        ("[^\\s\\W]+", "  abc_123! ", 0, 2..<9),
        ("[a-z-0]", "-", 0, 0..<1),
        ("[a-z-0]", "m", 0, 0..<1),
        ("[a-z-0]", "0", 0, 0..<1),
        ("[a-z-0]", "5", 0, nil),
        ("[a-b-d-f]", "-", 0, 0..<1),
        ("[a-b-d-f]", "c", 0, nil),
        ("[a-b-d-f]", "e", 0, 0..<1),
        ("[\\w-]", "-", 0, 0..<1),
        ("[\\w-]", "a", 0, 0..<1),
        ("[\\w-]", "!", 0, nil),
        ("[!-\\\\-]", "-", 0, 0..<1),
        ("[!-\\\\-]", "!", 0, 0..<1),
        ("[!-\\\\-]", "+", 0, 0..<1),
        ("[!-\\\\-]", "a", 0, nil),
        ("[&-\\&]", "&", 0, 0..<1),
        ("[&-\\&]", "-", 0, nil),
        ("[&-\\&]", "a", 0, nil),
        ("[a\\&&]", "&", 0, 0..<1),
        ("[a\\&&]", "a", 0, 0..<1),
        ("[a\\&&]", "b", 0, nil),
    ]

    /// Pathological for a backtracker: at this retry limit each must give up, not match.
    static let pathological: [(String, String, Int)] = [
        ("(a+)+b", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac", 500),
        ("a(?!(a+)+b)", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac", 500),
        ("(?<!(?:a|aa)+b)c", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac", 500),
        ("((a|a)+b)*", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac", 500),
        ("(a+)+b|a", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaac", 500),
    ]

    /// Outside the subset: refused at compile time, each with a reason.
    static let refused: [String] = [
        // Both match "aa" on Oniguruma. The numbered case reaches the reference,
        // the named one is refused earlier at the group.
        #"(a)\1"#, #"(?<n>a)\k<n>"#,
        "(^)*", "((?=a))*", "(^|a)*",
        #"\z"#, #"\Z"#, #"\G"#, #"\h"#, #"\R"#, #"\X"#, #"\K"#,
        #"\u0041"#, #"\k<n>"#, "(?~a)", "[[:alpha:]]",
        "\\p{L}",
        "\\x41",
        "\\A",
        "\\1",
        "abc\\",
        "[\\b]",
        "[]",
        "[a",
        "[[a]]",
        "[a&&b]",
        "[z-a]",
        "[a-\\w]",
        "*a",
        "a**",
        "a*+",
        "a{1}?",
        "a{,3}",
        "a{5,2}",
        "a{100001}",
        "a{999999999999999999999999999999}",
        "(?=a)*",
        "\\b*",
        "^*",
        "(?:^|a)*",
        "(?:\\bb?){2}",
        "(?:a?){50000}",
        "a)b",
        "(ab",
        "a]b",
        "(?i:a)",
        "(?<name>a)",
        "(?>a)",
        "(((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((a)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))",
        "(?<=a(?=b))b",
        "(?<!(a))b",
        "(?<=\\b)a",
    ]
}
