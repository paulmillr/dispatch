import DispatchCore
import Foundation
import XCTest

final class StreamingEnergyTests: XCTestCase {
    func testPowerBudgetMatchesMacAndIOSPolicies() {
        // Desktop / plugged-in foreground: unconstrained
        let pluggedIn = PowerBudget(PowerCondition(isLowPowerMode: false, onBattery: false, isConstrainedNetwork: false, isAppActive: true))
        XCTAssertNil(pluggedIn.frugalReason)
        XCTAssertEqual(pluggedIn.motionFrameLimit, Int.max)
        XCTAssertEqual(pluggedIn.terminalOutputFrameCap, 0)
        XCTAssertTrue(pluggedIn.allowsDecorativeMotion)

        // Battery foreground: 60 Hz motion, 30 Hz terminal output
        let battery = PowerBudget(PowerCondition(isLowPowerMode: false, onBattery: true, isConstrainedNetwork: false, isAppActive: true))
        XCTAssertEqual(battery.motionFrameLimit, 60)
        XCTAssertEqual(battery.terminalOutputFrameCap, 30)
        XCTAssertTrue(battery.allowsDecorativeMotion)

        // Inactive app on adapter: capped at 60 Hz motion, 30 Hz terminal output
        let inactive = PowerBudget(PowerCondition(isLowPowerMode: false, onBattery: false, isConstrainedNetwork: false, isAppActive: false))
        XCTAssertEqual(inactive.motionFrameLimit, 60)
        XCTAssertEqual(inactive.terminalOutputFrameCap, 30)

        // Low Data Mode (constrained network): frugal with .lowData
        let lowData = PowerBudget(PowerCondition(isLowPowerMode: false, onBattery: false, isConstrainedNetwork: true, isAppActive: true))
        XCTAssertEqual(lowData.frugalReason, .lowData)
        XCTAssertEqual(lowData.frugalReason?.label, "Low Data Mode")

        // Low Power Mode beats Low Data Mode as strongest reason, disables decorative motion, caps at 30 Hz
        let lowPower = PowerBudget(PowerCondition(isLowPowerMode: true, onBattery: true, isConstrainedNetwork: true, isAppActive: true))
        XCTAssertEqual(lowPower.frugalReason, .lowPower)
        XCTAssertEqual(lowPower.frugalReason?.label, "Low Power Mode")
        XCTAssertEqual(lowPower.motionFrameLimit, 30)
        XCTAssertEqual(lowPower.terminalOutputFrameCap, 30)
        XCTAssertFalse(lowPower.allowsDecorativeMotion)
    }

    func testIncrementalMarkdownMatchesFullParseAcrossEveryChunkSizeAndEdgeCase() {
        let samples: [String] = [
            // Mixed blocks: headings, paragraphs, code fences, rules, quotes, lists, checkboxes, tables
            """
            # Heading 1

            First paragraph line 1
            First paragraph line 2

            ```swift
            struct Foo {
                let x = 1
            }
            ```

            ---

            > A blockquote line
            - bullet one
            - [ ] unchecked task
            - [x] checked task
            1. numbered item

            | Col A | Col B |
            | --- | :---: |
            | 1 | `a | b` |
            | 2 | c \\| d |

            Trailing paragraph after table.
            """,
            // Adversarial pipe-then-divider traps (heading/quote/list/paragraph containing `|` followed by divider)
            """
            # A | B
            --- | ---
            x | y

            > Q | R
            | --- | --- |
            | 1 | 2 |

            - L | M
            --- | ---
            3 | 4

            P | Q
            ---
            after rule-like divider
            """,
            // CRLF line endings + emoji ZWJ + control characters + tilde fences + unclosed fence tail
            "Line 1\r\nLine 2 👩🏽‍💻\r\n\r\n~~~python\r\nprint('hi')\r\n~~~\r\n\r\n***\r\n\r\n```js\r\nconst a = 1;\r\n``",
            // Paragraph followed by rule-like text that turns back into paragraph (`---foo`)
            "Hello\n---foo\n\n---\n\n***\n___\nTail",
            // Multiple nested-looking fences (4 backticks enclosing 3 backticks)
            "````md\n```swift\nlet a = 1\n```\n````\n\nAfter nested fence\n",
        ]

        let chunkSizes = [1, 2, 3, 7, 19]

        for sample in samples {
            for chunkSize in chunkSizes {
                var previous: IncrementalMarkdownDocument?
                var prefix = ""
                var idx = sample.startIndex
                while idx < sample.endIndex {
                    let next = sample.index(idx, offsetBy: chunkSize, limitedBy: sample.endIndex) ?? sample.endIndex
                    prefix.append(contentsOf: sample[idx..<next])
                    idx = next

                    let incremental = IncrementalMarkdownDocument.parse(prefix, previous: previous)
                    let fullRich = TextRendering.rich(prefix)
                    let fullBlocks = ChatMarkdownBlock.parse(fullRich.text)

                    XCTAssertEqual(
                        incremental.blocks,
                        fullBlocks,
                        "Mismatch for chunkSize=\(chunkSize) on prefix:\n\(prefix)"
                    )
                    XCTAssertEqual(incremental.truncated, fullRich.truncated)
                    previous = incremental
                }
            }
        }
    }

    func testIncrementalMarkdownSealsCompletedPrefixAndFallsBackOnRewrite() {
        let part1 = "# Plan\n\nFirst paragraph.\n\n```swift\nlet a = 1\n```\n\nSecond "
        let doc1 = IncrementalMarkdownDocument.parse(part1)
        XCTAssertGreaterThanOrEqual(doc1.sealedCount, 3, "Heading, paragraph, and closed code block should be sealed")

        // Appending more text reuses the sealed prefix and keeps blocks identical to full parse.
        let part2 = part1 + "paragraph growing.\n\nThird block"
        let doc2 = IncrementalMarkdownDocument.parse(part2, previous: doc1)
        XCTAssertEqual(doc2.blocks, ChatMarkdownBlock.parse(TextRendering.rich(part2).text))
        XCTAssertGreaterThan(doc2.sealedCount, doc1.sealedCount)

        // Mutating an earlier character falls back cleanly to a full parse with identical output.
        let mutated = "# Edited\n\nFirst paragraph.\n\n```swift\nlet a = 1\n```\n\nSecond paragraph."
        let doc3 = IncrementalMarkdownDocument.parse(mutated, previous: doc2)
        XCTAssertEqual(doc3.blocks, ChatMarkdownBlock.parse(TextRendering.rich(mutated).text))
    }

    func testIncrementalMarkdownRespectsLineAndScalarTruncationLimits() {
        // Build a text exceeding TextRendering.richLineLimit (2,000 lines) in two stages.
        let chunkA = (0..<1_500).map { "Line \($0)" }.joined(separator: "\n") + "\n\n"
        let docA = IncrementalMarkdownDocument.parse(chunkA)
        XCTAssertFalse(docA.truncated)
        XCTAssertGreaterThan(docA.sealedCount, 0)

        let chunkB = chunkA + (1_500..<2_500).map { "Line \($0)" }.joined(separator: "\n")
        let docB = IncrementalMarkdownDocument.parse(chunkB, previous: docA)
        let fullRich = TextRendering.rich(chunkB)
        XCTAssertEqual(docB.truncated, fullRich.truncated)
        XCTAssertTrue(docB.truncated)
        XCTAssertEqual(docB.blocks, ChatMarkdownBlock.parse(fullRich.text))
    }

    func testIncrementalMarkdownComparesTheSealedPrefixByBytesNotCanonicalEquivalence() {
        // NFD "é" sealed (5 bytes), then NFC text (4 bytes): canonically equal, so `hasPrefix` matched and the tail was cut
        // one byte late ("ello world").
        let sealed = IncrementalMarkdownDocument.parse("e\u{0301}\n\nnext")
        XCTAssertGreaterThan(sealed.sealedCount, 0)
        for text in ["\u{00E9}\n\nhello world", "e\u{0301}\n\nhello world"] {
            XCTAssertEqual(IncrementalMarkdownDocument.parse(text, previous: sealed).blocks,
                           ChatMarkdownBlock.parse(TextRendering.rich(text).text), text.debugDescription)
        }
        let nfc = IncrementalMarkdownDocument.parse("\u{00E9}\n\nnext")
        let nfd = "e\u{0301}\n\nhello world"
        XCTAssertEqual(IncrementalMarkdownDocument.parse(nfd, previous: nfc).blocks, ChatMarkdownBlock.parse(TextRendering.rich(nfd).text))
    }
}
