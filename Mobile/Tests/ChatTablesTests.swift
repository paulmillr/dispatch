import DispatchCore
import SwiftUI
import XCTest
@testable import DispatchMobile

/// A reply's tables on the iPhone (docs/ios.md, Chat, Tables): found in the reply's text, an inline table's expand
/// button only while it is wider than its bubble, and the viewer going between tables and copying the shown one.
@MainActor
final class ChatTablesTests: XCTestCase {
    static let reply = """
    The two runs:

    | Run | Region | Duration | Cache hits | Cache misses | Workers | Retries | Outcome |
    | --- | --- | --- | --- | --- | --- | --- | --- |
    | nightly-418 | eu-west-3 | 41m 12s | 18,204 | 1,022 | 24 | 3 | passed after retries |
    | nightly-419 | us-east-2 | 38m 05s | 19,011 | 977 | 24 | 0 | passed |

    And the totals:

    | Total | Value |
    | --- | --- |
    | Runs | 2 |
    """

    func testARepliesTablesAreFoundCopiedAndNamed() {
        let tables = ChatTables.tables(in: Self.reply)
        XCTAssertEqual(tables.count, 2)
        XCTAssertEqual(tables[0].rows.first?.first, "Run")
        XCTAssertEqual(tables[0].rows.count, 3, "The header and two rows")
        XCTAssertEqual(ChatTables.copied(tables[1]), "Total\tValue\nRuns\t2")
        XCTAssertTrue(ChatTables.tables(in: "No table here, only a | in prose").isEmpty)
        XCTAssertEqual([0, 1, 2].map(ChatTables.menuTitle), [nil, "View Table", "View Tables"])
        XCTAssertEqual(ChatTablesViewer.title(page: 1, of: 2), "Table 2 of 2")
        XCTAssertEqual(ChatTablesViewer.title(page: 0, of: 1), "Table")
    }

    /// Numbers stand on the right, where their places line up, unless the divider says otherwise; the rest on the left.
    func testColumnsOfNumbersAlignRightUnlessTheDividerSays() throws {
        let numbers = ChatTables.tables(in: Self.reply)[0].alignments
        XCTAssertEqual(numbers, [.leading, .leading, .trailing, .trailing, .trailing, .trailing, .trailing, .leading],
                       "Run, Region and Outcome are words; durations, counts and retries are numbers")
        let stated = try XCTUnwrap(ChatTables.tables(in: "| A | B | C |\n| :---: | --- | ---: |\n| 1 | 2 | x |").first).alignments
        XCTAssertEqual(stated, [.center, .leading, .trailing], "As written; a plain --- beside colons is the left")
        let sparse = try XCTUnwrap(ChatTables.tables(in: "| Name | Size |\n| --- | --- |\n| a | 1.2 GB |\n| b | — |\n| c | **-3.5%** |").first)
        XCTAssertEqual(sparse.alignments, [.leading, .trailing], "A dash cell and marks don't stop a column being numbers")
        XCTAssertEqual(["1,022", "$12", "0:42", "41m 12s", "~3x"].filter(ChatMarkdownBlock.isNumber).count, 5)
        XCTAssertEqual(["nightly-418", "eu-west-3", "2026-12-20", "v1.2", "passed"].filter(ChatMarkdownBlock.isNumber), [])
    }

    /// The wide table, in a phone's bubble, shows its expand button, which names it; the narrow one fits and has none.
    func testOnlyATableWiderThanItsBubbleOffersToOpen() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let tables = ChatTables.tables(in: Self.reply)
        let rows = tables.map { table in table.rows.map { row in row.map { MobileChatMarkdown.text($0) } } }
        let opened = Opened()
        let view = VStack(alignment: .leading, spacing: 20) {
            ChatInlineTable(rows: rows[0])
            ChatInlineTable(rows: rows[1])
        }
        .frame(width: 300)
        .environment(\.chatOpenTable) { opened.cells.append($0) }
        let window = try await host(view)
        defer { window.isHidden = true }
        var buttons: [NSObject] = []
        try await TestSupport.eventually(diagnostic: "buttons \(buttons.count)") {
            buttons = AccessibilityLabelTests.elements(in: window).filter { $0.accessibilityLabel == "View table" }
            return buttons.count == 1
        }
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(AccessibilityLabelTests.elements(in: window).filter { $0.accessibilityLabel == "View table" }.count, 1,
                       "Only the wide table")
        XCTAssertTrue(buttons[0].accessibilityActivate())
        XCTAssertEqual(opened.cells, [ChatTables.plain(rows[0])])
        XCTAssertEqual(opened.cells.first, ChatTables.plain(tables[0]), "The thread finds it among the reply's tables")
    }

    /// Opened at the second table: the pager's ‹ goes to the first, › back to the second (Copy's text: `copied`).
    func testTheViewerGoesBetweenTablesAndCopiesTheShownOne() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let tables = ChatTables.tables(in: Self.reply)
        let window = try await host(ChatTablesViewer(tables: tables, page: 1))
        defer { window.isHidden = true }
        func element(_ label: String) -> NSObject? { AccessibilityLabelTests.elements(in: window).first { $0.accessibilityLabel == label } }
        try await TestSupport.eventually(diagnostic: labels(window)) { element("Table 2 of 2") != nil }
        XCTAssertTrue(try XCTUnwrap(element("Previous Table")).accessibilityActivate())
        try await TestSupport.eventually(diagnostic: labels(window)) { element("Table 1 of 2") != nil }
        XCTAssertTrue(try XCTUnwrap(element("Next Table")).accessibilityActivate())
        try await TestSupport.eventually(diagnostic: labels(window)) { element("Table 2 of 2") != nil }
        XCTAssertNotNil(element("Copy"))
    }

    /// On its side (compact height) the viewer has no navigation bar: Close, the pager and Copy stand in the island's
    /// rail, as a file preview's do, so the table has the screen's height with nothing over it.
    func testOnItsSideTheViewerKeepsItsControlsInTheRail() async throws {
        AccessibilityLabelTests.enableAccessibility()
        let tables = ChatTables.tables(in: Self.reply)
        let window = try await host(ChatTablesViewer(tables: tables, page: 0).environment(\.verticalSizeClass, .compact))
        defer { window.isHidden = true }
        func labels() -> [String] { AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel) }
        try await TestSupport.eventually(diagnostic: labels().joined(separator: " | ")) {
            ["Close", "Previous Table", "Next Table", "Copy"].allSatisfy(labels().contains)
        }
        XCTAssertFalse(labels().contains("Table 1 of 2"), "No navigation bar title: \(labels())")
        XCTAssertTrue(try XCTUnwrap(AccessibilityLabelTests.elements(in: window).first { $0.accessibilityLabel == "Next Table" }).accessibilityActivate())
        try await TestSupport.eventually(diagnostic: labels().joined(separator: " | ")) { labels().contains("Total") }
    }

    private final class Opened { var cells: [[[String]]] = [] }

    private func labels(_ window: UIWindow) -> String {
        AccessibilityLabelTests.elements(in: window).compactMap(\.accessibilityLabel).joined(separator: " | ")
    }

    private func host(_ view: some View) async throws -> UIWindow {
        let found = await TestSupport.windowScene()
        let scene = try XCTUnwrap(found)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 700)
        window.rootViewController = UIHostingController(rootView: view)
        window.isHidden = false
        return window
    }
}
