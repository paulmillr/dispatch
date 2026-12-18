import DispatchCore
import Foundation
import XCTest

final class ChatInlineMathTests: XCTestCase {
    private func tex(_ text: String) -> [String] { ChatInlineMath.spans(in: text).map(\.tex) }

    func testSpansFollowPandocsDollarRule() {
        XCTAssertEqual(tex("Euler: $e^{i\\pi} + 1 = 0$."), ["e^{i\\pi} + 1 = 0"])
        XCTAssertEqual(tex("$a$ and $b$"), ["a", "b"])
        XCTAssertEqual(tex("the $n$th term"), ["n"])
        XCTAssertEqual(tex("Use \\(x^2\\) here"), ["x^2"])
    }

    func testPricesAndShellVariablesStayText() {
        for text in ["It costs $5 and $10.", "Between $5 and $10", "echo $HOME", "export PATH=$PATH", "$HOME and $PATH",
                     "$ 5 and 6 $", "a $x $ b", "$20,000-$30,000", "Prices: $3.50 or $4"] {
            XCTAssertEqual(tex(text), [], text)
            XCTAssertEqual(ChatInlineMath.plain(text), text, text)
        }
    }

    func testCodeEscapesDisplayMathAndUnclosedSpansStayText() {
        XCTAssertEqual(tex("Run `echo $x$` then $y$"), ["y"])
        XCTAssertEqual(tex("``a $b` c$`` and $d$"), ["d"])
        XCTAssertEqual(tex("```sh\necho $a$ $b$\n```\n$c$"), ["c"])
        XCTAssertEqual(tex("\\$5 and $x$"), ["x"])
        XCTAssertEqual(tex("a \\$x\\$ b"), [])
        XCTAssertEqual(tex("$$x^2$$"), [])
        XCTAssertEqual(tex("Streaming $x^2 + y"), [])
        XCTAssertEqual(tex("Streaming \\(x^2"), [])
        XCTAssertEqual(tex("$a\n\nb$"), [], "A blank line ends the paragraph")
    }

    func testTheUnclosedOpeningIsWhereTheRevealHolds() {
        let text = "Done: $a$, now $x^2 + y"
        let at = try! XCTUnwrap(ChatInlineMath.unclosedOpening(in: Substring(text)))
        XCTAssertEqual(String(text[at...]), "$x^2 + y")
        XCTAssertNil(ChatInlineMath.unclosedOpening(in: "All closed: $a$ and `$b`"))
        XCTAssertNotNil(ChatInlineMath.unclosedOpening(in: "Prices $5"), "A price may still be an opener while it streams")
    }

    func testConversionToUnicode() {
        XCTAssertEqual(ChatInlineMath.convert("\\alpha + \\beta \\le \\Omega"), "α + β ≤ Ω")
        XCTAssertEqual(ChatInlineMath.convert("x^2 + y^{10} = z_i"), "x² + y¹⁰ = zᵢ")
        XCTAssertEqual(ChatInlineMath.convert("a_{n+1}"), "aₙ₊₁")
        XCTAssertEqual(ChatInlineMath.convert("e^{i\\pi}"), "e^{iπ}", "No superscript π: left as typed")
        XCTAssertEqual(ChatInlineMath.convert("x_\\alpha"), "x_α")
        XCTAssertEqual(ChatInlineMath.convert("x_{qz}"), "x_{qz}", "q has no subscript")
        XCTAssertEqual(ChatInlineMath.convert("\\frac{a}{b}"), "a⁄b")
        XCTAssertEqual(ChatInlineMath.convert("\\frac{1}{2} \\cdot \\sqrt{2} \\times 3"), "1⁄2 ⋅ √2 × 3")
        XCTAssertEqual(ChatInlineMath.convert("\\sqrt{x+1}"), "√(x+1)")
        XCTAssertEqual(ChatInlineMath.convert("\\sum_{i=1}^{n} i \\approx \\infty"), "∑ᵢ₌₁ⁿ i ≈ ∞")
        XCTAssertEqual(ChatInlineMath.convert("\\prod \\int \\pm \\ne \\ge \\to \\in"), "∏ ∫ ± ≠ ≥ → ∈")
        XCTAssertEqual(ChatInlineMath.convert("90^\\circ"), "90°")
        XCTAssertEqual(ChatInlineMath.convert("\\foo{x} + \\mathbb{R}"), "\\foox + \\mathbbR", "Unknown commands stay as typed")
        XCTAssertEqual(ChatInlineMath.convert("\\{a\\}"), "{a}")
    }

    #if canImport(Darwin)
    func testMarkdownNeverReadsInsideMathAndMathIsMarked() {
        let value = ChatInlineMath.parse("Let $a_1 * b_2$ and *bold* $x\\_y$")
        XCTAssertEqual(String(value.characters), "Let a₁ * b₂ and bold x_y")
        let math = value.runs.filter { $0[ChatMathAttribute.self] == true }.map { String(value[$0.range].characters) }
        XCTAssertEqual(math, ["a₁ * b₂", "x_y"])
        let emphasized = value.runs.filter { $0.inlinePresentationIntent?.contains(.emphasized) == true }
            .map { String(value[$0.range].characters) }
        XCTAssertEqual(emphasized, ["bold"], "Markdown outside math still applies; inside it never does")
    }

    func testPolicyKeepsLinksFilteredAndPlainCountsMatchTheDrawnText() {
        let text = "See [docs](https://example.com) for $\\alpha^2$ and `$x$`"
        let value = ChatMarkdownPolicy.inline(text)
        XCTAssertEqual(String(value.characters), "See docs for α² and $x$")
        XCTAssertEqual(ChatInlineMath.plain(text), String(value.characters))
        XCTAssertNotNil(value.runs.first { $0.link != nil })
        XCTAssertEqual(ChatMarkdownPolicy.inline("javascript $x$ [x](javascript:alert(1))").runs.filter { $0.link != nil }.count, 0)
    }

    func testMarkersInTheSourceAndCombiningMarksAfterASpan() {
        let marker = String(Character(Unicode.Scalar(UInt32(0xFDD0))!))
        XCTAssertEqual(ChatInlineMath.plain("a" + marker + "b"), "ab", "A marker already in the text is dropped")
        // A combining mark right after a run's end marker: the markers go by scalar, the mark stays on the text.
        let close = String(Character(Unicode.Scalar(UInt32(0xFDD1))!))
        let resolved = ChatInlineMath.resolve(AttributedString("a" + marker + "x" + close + "\u{0301} y"))
        XCTAssertEqual(Array(String(resolved.characters).unicodeScalars), Array("ax\u{0301} y".unicodeScalars))
    }
    #endif
}
