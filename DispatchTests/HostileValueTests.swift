import DispatchCore
import CryptoKit
import DispatchWire
import XCTest
@_spi(Test) import Term
#if canImport(AppKit)
@testable import DispatchApp
#else
@testable import DispatchMobile
#endif

/// On both apps: values a host's helper may send (any number, any repeat, any length: `HostileValues`) through
/// the shared code that takes them from the wire, as far as it runs without a helper. Nothing traps or hangs, and a
/// value a consumer cannot take is refused whole. Each case logs its seed and index first (a trap ends the process).
@MainActor
final class HostileValueTests: XCTestCase {
    // MARK: Makers

    static func layout(_ v: inout HostileValues, panes: [UInt16], depth: Int = 0) -> Api.MuxLayout {
        let cell: Api.MuxCell
        if depth < 3, v.below(3) == 0 {
            cell = .split(.init(axis: .init(rawValue: v.int()), children: v.list(many: 40) { layout(&$0, panes: panes, depth: depth + 1) }))
        } else if v.below(8) == 0 {
            cell = .unknown(v.int(), v.bytes(long: 64))
        } else {
            cell = .pane(.init(id: panes.isEmpty || v.below(6) == 0 ? v.id() : v.pick(panes)))
        }
        return Api.MuxLayout(x: v.int(), y: v.int(), cols: v.int(), rows: v.int(), cell: cell, divider: v.maybe { $0.int() })
    }

    static func pane(_ v: inout HostileValues) -> Api.MuxPane {
        Api.MuxPane(id: v.id(), title: v.string(long: 2_000), directory: v.maybe { $0.bytes(long: 2_000) }, cols: v.int(), rows: v.int(),
                    chat: v.maybe { $0.int() }, activity: v.maybe { $0.signed() }, detached: v.bool(), target: v.maybe { $0.key("%") },
                    hidden: v.bool(), busy: v.maybe { $0.bool() })
    }

    static func window(_ v: inout HostileValues) -> Api.MuxWindow {
        let panes = v.list(many: 60, pane)
        let ids = panes.map(\.id)
        return Api.MuxWindow(id: v.id(), name: v.string(long: 2_000), renamed: v.bool(), active: v.maybe { $0.bool() ? $0.pick(ids.isEmpty ? [0] : ids) : $0.int() },
                             zoomed: v.bool(), detached: v.bool(), layout: v.maybe { layout(&$0, panes: ids) }, panes: panes,
                             target: v.maybe { $0.key("@") }, collapsed: v.bool(), numbered: v.bool(), visible: v.maybe { layout(&$0, panes: ids) })
    }

    /// Half the trees are well formed (ids and keys each once, layouts naming their own panes) with hostile numbers,
    /// names and sizes, so the consumers past `valid` run; the other half are anything.
    static func tree(_ v: inout HostileValues) -> Api.MuxTree {
        if v.bool() { return wellFormed(&v) }
        let sessions = v.list(many: 20) { v in
            Api.MuxSession(id: v.id(), name: v.string(long: 2_000), active: v.maybe { $0.int() }, detached: v.bool(),
                           windows: v.list(many: 20, window), target: v.maybe { $0.key("$") })
        }
        return Api.MuxTree(active: v.maybe { $0.int() }, sessions: sessions, focus: v.maybe { $0.int() },
                           detached: v.list(many: 4, window), key: v.maybe { $0.string(long: 500) })
    }

    static func wellFormed(_ v: inout HostileValues) -> Api.MuxTree {
        var next: UInt16 = 10
        func fresh() -> UInt16 { next += 1; return next }
        func split(_ v: inout HostileValues, _ ids: [UInt16], depth: Int) -> Api.MuxLayout {
            let cell: Api.MuxCell
            if ids.count == 1 || depth > 2 || ids.count > 6 && v.bool() {
                cell = ids.count == 1 ? .pane(.init(id: ids[0])) : .split(.init(axis: .init(rawValue: v.int()), children: ids.map { .init(cell: .pane(.init(id: $0))) }))
            } else {
                let cut = 1 + v.below(ids.count - 1)
                cell = .split(.init(axis: .init(rawValue: v.int()), children: [split(&v, Array(ids[..<cut]), depth: depth + 1), split(&v, Array(ids[cut...]), depth: depth + 1)]))
            }
            return Api.MuxLayout(x: v.int(), y: v.int(), cols: v.int(), rows: v.int(), cell: cell, divider: v.maybe { $0.int() })
        }
        func window(_ v: inout HostileValues) -> Api.MuxWindow {
            let id = fresh()
            let panes = (0..<v.pick([1, 1, 2, 3, 8])).map { _ -> Api.MuxPane in
                let pane = fresh()
                return Api.MuxPane(id: pane, title: v.string(long: 2_000), directory: v.maybe { $0.bytes(long: 6_000) }, cols: v.int(), rows: v.int(),
                                   chat: v.maybe { $0.int() }, activity: v.maybe { $0.signed() }, detached: v.below(5) == 0, target: "%\(pane)",
                                   hidden: v.below(5) == 0, busy: v.maybe { $0.bool() })
            }
            let ids = panes.map(\.id)
            return Api.MuxWindow(id: id, name: v.string(long: 2_000), renamed: v.bool(), active: v.maybe { $0.pick(ids) }, zoomed: v.bool(),
                                 detached: v.below(6) == 0, layout: v.below(4) == 0 ? nil : split(&v, ids, depth: 0), panes: panes, target: "@\(id)",
                                 collapsed: v.bool(), numbered: v.bool(), visible: v.below(4) == 0 ? split(&v, Array(ids.prefix(1)), depth: 0) : nil)
        }
        let sessions = (0..<v.pick([0, 1, 1, 2, 5])).map { _ -> Api.MuxSession in
            let id = fresh()
            return Api.MuxSession(id: id, name: v.string(long: 2_000), active: v.maybe { $0.int() }, detached: v.below(5) == 0,
                                  windows: (0..<v.pick([0, 1, 2, 6])).map { _ in window(&v) }, target: "$\(id)")
        }
        return Api.MuxTree(active: sessions.first.map(\.id), sessions: sessions, focus: v.maybe { $0.int() },
                           detached: (0..<v.pick([0, 0, 1])).map { _ in window(&v) }, key: v.maybe { $0.string(long: 500) })
    }

    static func line(_ v: inout HostileValues, cols: UInt16) -> Api.PtyLine {
        let attrs = v.list(many: 20) { v in
            Api.PtyAttr(fg: v.pick([.default, .index(v.int()), .rgb(.init(red: v.int(), green: v.int(), blue: v.int())), .unknown(v.int(), [])]),
                        bg: v.pick([.default, .index(v.int())]))
        }
        let runs = v.list(many: 400) { Api.PtyRun(length: $0.int(), attr: $0.int()) }
        return Api.PtyLine(cols: v.bool() ? cols : v.int(), wrapped: v.bool(), text: v.bytes(long: 4_000), attrs: attrs, runs: runs)
    }

    static func state(_ v: inout HostileValues) -> Api.PtyState {
        let cols: UInt16 = v.int(), rows: UInt16 = v.int()
        let (start, end) = v.range()
        let images = v.list(many: 8) { v in
            Api.PtyImage(hash: v.bool() ? Array(SHA256.hash(data: Data([1, 2, 3, 4]))) : v.bytes(long: 64), format: .init(rawValue: v.int()),
                         zlib: v.bool(), width: v.int(), height: v.int(), size: v.int(), column: v.signed(), row: v.signed(),
                         offsetX: v.int(), offsetY: v.int(), crop: .init(x: v.int(), y: v.int(), width: v.int(), height: v.int()),
                         cols: v.int(), rows: v.int(), z: v.signed(), imageId: v.id(), placementId: v.id(), virtual: v.bool())
        }
        var state = Api.PtyState(cols: cols, rows: rows, cursor: v.maybe { Api.PtyCursor(x: $0.int(), y: $0.int(), shape: .init(rawValue: $0.int()), blink: $0.bool()) },
                                 mouse: .init(rawValue: v.int()), pointer: .init(rawValue: v.int()), lines: v.list(many: 200) { line(&$0, cols: cols) },
                                 top: v.maybe { $0.int() }, historyStart: start, historyEnd: end, images: images, bracketedPaste: v.bool(),
                                 title: v.string(long: 4_000), cwd: v.string(long: 4_000))
        // Half are numbered as an honest helper numbers them (so the drawing runs on them), with hostile content.
        if v.bool() {
            state.historyStart = min(start, end) % (MobileDrawing.rowLimit / 2)
            state.historyEnd = state.historyStart + max(start, end) % 1_000_000
            state.top = state.top.map { state.historyStart + $0 % (state.historyEnd - state.historyStart + 1) }
            state.cursor = state.rows == 0 ? nil : Api.PtyCursor(x: UInt16(v.below(Int(state.cols) + 1)), y: UInt16(v.below(Int(state.rows))))
        }
        return state
    }

    static func header(_ v: inout HostileValues) -> String {
        func number(_ v: inout HostileValues) -> String {
            v.pick([String(v.int(UInt64.self)), String(v.signed(Int64.self)), String(v.int(UInt32.self)), "", "x", "99999999999999999999999"])
        }
        let ats = String(repeating: "@", count: v.pick([1, 2, 2, 2, 3, 4]))
        return "\(ats) -\(number(&v)),\(number(&v)) +\(number(&v))\(v.bool() ? "," + number(&v) : "") \(ats)\(v.bool() ? " section" : "")"
    }

    static func diff(_ v: inout HostileValues) -> String {
        (0..<v.count(many: 200)).map { _ -> String in
            v.below(4) == 0 ? header(&v) : v.pick([" ", "+", "-", "\\", "", "++", "--", "Binary files ", "rename from "]) + v.string(long: 500)
        }.joined(separator: "\n")
    }

    // MARK: Mux trees (Mux.Tree, the tree every consumer takes)

    /// A tree is valid only when its ids and keys are each once and its layouts name their window's own panes; a valid
    /// one's parent chains end, and its consumers' walks finish.
    func testMuxTreesFromAHostAreCheckedWhole() {
        var valid = 0
        hostile("mux.tree", seed: 0xD15A_7C40, cases: 400) { v in (Self.tree(&v), v.pick([UInt16(0), 9, .max])) } feed: { tree, backend in
            let checked = Mux.Tree(tree, backend: backend)
            if checked.valid { valid += 1 }
            let all = checked.order.map(\.id) + [checked.backend]
            if checked.valid {
                XCTAssertEqual(Set(all).count, all.count, "a valid tree repeats no id")
                XCTAssertEqual(Set(checked.order.map(\.key)).count, checked.order.count, "a valid tree repeats no key")
            }
            // Only a valid tree is walked (every consumer drops the others): its parent chains are a few nodes long.
            for node in checked.order.prefix(200) where checked.valid {
                _ = checked.under(node.id, checked.backend)
                _ = checked.panes(under: node.id)
            }
        }
        XCTAssertGreaterThan(valid, 100, "the consumers past the check ran on few trees")
    }

    // MARK: Terminal states and history (MobileDrawing: what both apps' panes draw from)

    private func surface(cols: Int, rows: Int) -> Surface {
        let t = Terminal(TerminalOptions(cols: cols, rows: rows))
        let s = Surface(terminal: t, options: HandlerOptions(), size: RenderSize(screen: (cols * 10, rows * 20), cell: (10, 20)),
                        now: { 0 }, entropy: { [UInt8](repeating: 1, count: $0) })
        s.stream.handler.setMode(Mode("wraparound"), false)
        t.resize(cols: cols, rows: rows, cellWidth: 10, cellHeight: 20)
        return s
    }

    /// A state is drawn only when `admits` takes it (history bounds and top within the row limit, the cursor in its
    /// grid); its lines, runs, attributes and images draw whatever they say, never past the terminal.
    func testPtyStatesFromAHostDrawOrAreRefused() {
        let bytes = Data([1, 2, 3, 4]), hash = Data(SHA256.hash(data: bytes))
        var drawn = 0
        defer { XCTAssertGreaterThan(drawn, 60, "few states reached the drawing") }
        hostile("pty.state", seed: 0x5EED_0001, cases: 300) { v in (Self.state(&v), v.pick([1, 2, 8, 80]), v.pick([1, 3, 24])) } feed: { state, cols, rows in
            let admitted = MobileDrawing.admits(state)
            if admitted {
                XCTAssertLessThanOrEqual(state.historyEnd, MobileDrawing.rowLimit)
                if let cursor = state.cursor { XCTAssertLessThan(cursor.y, state.rows) }
            } else {
                let bad = state.historyStart > MobileDrawing.rowLimit || state.historyEnd > MobileDrawing.rowLimit
                    || (state.top ?? 0) > MobileDrawing.rowLimit || state.cursor.map { $0.y >= state.rows || $0.x > state.cols } == true
                XCTAssertTrue(bad, "a state refused for no reason")
            }
            // What the views draw (Pane and the iPhone's feed draw only admitted states) never traps.
            guard admitted else { return }
            drawn += 1
            let screen = surface(cols: cols, rows: rows)
            MobileDrawing.draw(state, on: screen)
            var images = MobileDrawing.Images()
            images.draw(state.images, blobs: [hash: bytes], on: screen)
            MobileDrawing.push(state.lines, on: surface(cols: cols, rows: rows))
        }
    }

    func testPtyHistoryFromAHostIsRefusedOutOfOrder() {
        hostile("pty.history", seed: 0x5EED_0002, cases: 300) { v -> Api.PtyHistory in
            var (start, end) = v.range()
            if v.bool() { (start, end) = (min(start, end) % (1 << 40), min(start, end) % (1 << 40) + 300) }
            return Api.PtyHistory(range: .init(start: start, end: end), lines: v.list(many: 300) { Self.line(&$0, cols: 8) })
        } feed: { history in
            let admitted = MobileDrawing.admits(history)
            XCTAssertEqual(admitted, history.range.start <= history.range.end && history.range.end <= MobileDrawing.rowLimit)
            if admitted { MobileDrawing.push(history.lines, on: surface(cols: 8, rows: 3)) }
        }
    }

    // MARK: Diffs (ToolDocument and GitDiffPresentation, both apps' diff views)

    func testDiffTextFromAHostNumbersOnlyWhatAFileCanHave() {
        hostile("diff", seed: 0x5EED_0003, cases: 400) { v in Self.diff(&v) } feed: { text in
            let lines = text.components(separatedBy: "\n")
            for number in ToolDocument.lineNumbers(lines).compactMap({ $0 }) {
                XCTAssertTrue((0...Int(Int32.max) + lines.count).contains(number), "\(number)")
            }
            #if canImport(AppKit)
            let parsed = GitDiffPresentation.parse(text)
            for hunk in parsed.hunks {
                XCTAssertTrue([hunk.oldStart, hunk.oldCount, hunk.newStart, hunk.newCount].allSatisfy { (0...Int(Int32.max)).contains($0) })
            }
            XCTAssertTrue(parsed.gaps.allSatisfy { $0.count > 0 })
            _ = parsed.rows(allOpen: true, sourceLines: 50)
            _ = parsed.rows(opened: Set(parsed.folds.map(\.start)), openedGaps: Set(parsed.gaps.map(\.hunk)), sourceLines: 100_000)
            #endif
        }
    }

    // MARK: Git states (GitLink, both apps' Commits and uncommitted changes)

    func testGitStatesFromAHostBecomeModels() async throws {
        var values = HostileValues(seed: 0x5EED_0004)
        for index in 0..<200 {
            FileHandle.standardError.write(Data("hostile git seed=0x5EED0004 case=\(index)\n".utf8))
            let status = Api.GitStatus(branch: values.maybe { $0.string() }, ahead: values.int(), behind: values.int(),
                                       changes: values.list { v in Api.GitChange(path: v.string(long: 4_000), oldPath: v.maybe { $0.string() },
                                                                                 kind: .init(rawValue: v.int()), area: .init(rawValue: v.int()),
                                                                                 additions: v.maybe { $0.int() }, deletions: v.maybe { $0.int() }, binary: v.bool()) },
                                       truncated: values.bool())
            _ = GitLink.status(status)
            let commits = values.list(many: 250) { v in
                Api.GitLogCommit(hash: v.key("c"), parents: v.list(many: 5) { $0.key("c") }, subject: v.string(), author: v.string(), date: v.signed(),
                                 refs: v.list(many: 5) { Api.GitRef(name: $0.string(), kind: .init(rawValue: $0.int()), current: $0.bool()) },
                                 signature: v.maybe { .init(rawValue: $0.int()) }, zone: v.maybe { $0.string() },
                                 committer: v.maybe { Api.GitPerson(name: $0.string(), date: $0.signed(), zone: $0.string()) })
            }
            _ = commits.map(GitLink.commit)
            let diff = Api.GitDiff(path: values.string(), text: Self.diff(&values), binary: values.bool(), oldSize: values.maybe { $0.int() },
                                   newSize: values.maybe { $0.int() }, truncated: values.bool())
            let converted = GitLink.diff(diff)
            #if canImport(AppKit)
            _ = GitDiffPresentation.parse(converted.text)
            #else
            _ = converted
            #endif
            // The log's pages: whatever a host counts and pages, the window read is the asked one or less.
            let count: UInt32 = values.int(), truncated = values.bool(), skip = values.pick([0, 1, 199, 200, 201, Int(Int32.max)])
            let page = try await GitLink.log(0, root: "/fixture", scope: .all, match: .everything, skip: skip, count: values.pick([0, 1, 50, 200])) { _, _, item in
                switch item {
                case .count: return .count(.init(count: count, truncated: truncated))
                case .page: return .page(.init(commits: commits, truncated: truncated))
                default: return nil
                }
            }
            XCTAssertLessThanOrEqual(page.commits.count, 200)
        }
    }

    // MARK: Chat values (HelperChat's converters, both apps' chat)

    func testChatValuesFromAHostConvert() {
        hostile("chat", seed: 0x5EED_0005, cases: 300) { v -> Api.ChatValue in
            let questions = v.list(many: 20) { v in
                Api.ChatQuestion(id: v.key("q"), header: v.string(), text: v.key("Which?"), secret: v.bool(),
                                 options: v.list(many: 30) { Api.ChatChoice(id: $0.key("o"), label: $0.key("A"), detail: $0.maybe { $0.string() }) },
                                 multiple: v.bool(), custom: v.bool(), content: [])
            }
            let interactions = v.list(many: 6) { v in
                Api.ChatInteraction(id: v.key("i"), key: v.maybe { $0.key("k") }, approval: v.bool(), blocking: v.bool(), questions: questions,
                                    turn: v.maybe { $0.key("t") }, record: v.maybe { $0.key("r") })
            }
            let queue = v.list(many: 60) { v in
                Api.ChatQueued(id: v.key("q"), mode: .init(rawValue: v.int()), revision: v.int(), editable: v.bool(), editing: v.bool(),
                               paused: v.maybe { .init(rawValue: $0.int()) }, error: v.maybe { $0.string() })
            }
            return Api.ChatValue(harness: v.string(), busy: v.bool(), model: v.maybe { $0.string() }, fast: v.bool(), title: v.maybe { $0.string() },
                                 version: v.maybe { $0.string() }, agents: v.list { $0.key("a") }, commands: v.list { $0.string(long: 300) },
                                 queue: queue, interactions: interactions, key: v.string(), conversation: v.maybe { $0.string() },
                                 transcript: v.maybe { $0.bytes() },
                                 shells: v.list { Api.ChatBackgroundShell(id: $0.key("s"), name: $0.maybe { $0.string() }, command: $0.maybe { $0.string() }, startedMs: $0.maybe { $0.int() }) })
        } feed: { value in
            _ = ChatLink.state(value)
            _ = ChatLink.binding(value)
            _ = value.queue.map(ChatLink.queued)
            for interaction in value.interactions.map(ChatLink.interaction) {
                let first = interaction.questions.first
                _ = interaction.answers(first.map { [$0.id: $0.options.first?.label ?? "free text"] } ?? [:])
            }
        }
    }

    static func record(_ v: inout HostileValues, depth: Int = 0) -> Api.ChatRecord {
        let read = Api.ChatRead(path: v.bytes(long: 300), selection: v.pick([.all, .lines(.init(start: v.int(), end: v.int())),
                                                                             .first(.init(count: v.int())), .last(.init(count: v.int()))]))
        let tool = Api.ChatTool(kind: v.pick(["patch", "read", "shell", "search", v.string(long: 100)]), title: v.string(long: 300),
                                input: v.string(long: 5_000), read: v.maybe { _ in read }, shell: v.maybe { Api.ChatShell(command: $0.string(), kind: $0.string()) },
                                children: depth < 2 ? v.list(many: 5) { record(&$0, depth: depth + 1) } : [], orchestration: v.bool(), patch: v.bool(),
                                additions: v.int(), deletions: v.int())
        return Api.ChatRecord(id: v.key("r"), turn: v.maybe { $0.key("t") }, kind: .init(rawValue: v.int()), text: v.string(), title: v.string(long: 300),
                              content: v.list(many: 5) { v in v.pick([.code(.init(language: v.string(long: 30), text: v.string())),
                                                                       .markdown(.init(text: v.string())), .unknown(v.int(), [])]) },
                              completed: v.bool(), exitCode: v.maybe { $0.signed() }, patch: v.maybe { .init(rawValue: $0.int()) },
                              documents: v.list(many: 4) { Api.ChatDocument(path: $0.bytes(long: 300), change: $0.maybe { .init(rawValue: $0.int()) }) },
                              tool: v.maybe { _ in tool }, inlineReasoning: v.bool(), timeMs: v.maybe { $0.signed() }, activityMs: v.maybe { $0.signed() })
    }

    /// A host's records through the converter, the transcript merge, each turn's steps and summary, and each item's tool
    /// card: any id, count, time or nesting.
    func testChatRecordsFromAHostBecomeTurnsAndSteps() {
        let link = ChatLink(route: 0, pane: nil, chat: nil)
        hostile("chat.records", seed: 0x5EED_0006, cases: 150) { v in v.list(many: 60) { Self.record(&$0) } } feed: { records in
            var transcript = ChatTranscript()
            transcript.mergeHistorical(link.converted(records).compactMap(\.display))
            for turn in transcript.turns {
                let summary = ChatTurnSummary(turn)
                _ = (summary.caption, summary.additions, summary.deletions)
                for item in turn.items {
                    let step = ChatStep(item, directory: "/fixture")
                    _ = (step.detail, step.additions.adding(saturating: step.deletions))
                    _ = ToolPresentation(item).readCommand?.firstLine
                }
            }
        }
    }

    // MARK: Values larger than the helper's link carries

    /// The helper replaces a value larger than its link carries instead of dropping it (a git state's error, a chat
    /// listing's error, a text that is its sentence, absent records, list or catalog, a files listing cut to nothing).
    /// Each reads as the one too-large message, never as an empty view, an endless wait or the helper's sentence.
    func testAValueTooLargeForTheLinkSaysSo() throws {
        let why = "too_large: the value is larger than the link carries (12000000 bytes)"
        func tooLarge(_ body: () throws -> Any?, _ what: String) {
            XCTAssertThrowsError(try body(), what) { XCTAssertEqual($0 as? HelperFailure, HelperFailure.tooLarge, what) }
        }
        // Git: the state's error.
        tooLarge({ try GitLink.value(Api.GitUpdate(object: 3, version: 9, state: nil, error: why)) }, "git state")
        XCTAssertThrowsError(try GitLink.value(Api.GitUpdate(object: 3, version: 9, error: "fatal: bad object"))) {
            XCTAssertNotEqual($0 as? HelperFailure, HelperFailure.tooLarge, "git's own error keeps its words")
        }
        // Chat: a listing replaced with its error, absent records, list and catalog.
        let replaced = Api.ChatListing(blocks: [[1]], open: [2], generation: "g", error: why)
        tooLarge({ try ChatLink.listing(.chat(.listing(.init(object: 5, version: 2, listing: replaced)))) }, "chat listing")
        XCTAssertEqual(ChatLink.failure(replaced), HelperFailure.tooLarge)
        XCTAssertEqual(ChatLink.failure(Api.ChatListing(error: "the transcript could not be read")),
                       HelperFailure(code: "unavailable", message: "the transcript could not be read"))
        XCTAssertNil(ChatLink.failure(Api.ChatListing()))
        XCTAssertNotNil(try ChatLink.listing(.chat(.listing(.init(object: 5, version: 2, listing: Api.ChatListing())))), "an ordinary listing")
        XCTAssertNotNil(try ChatLink.listing(.chat(.listing(.init(object: 5, version: 2, listing: nil)))), "a chat gone is not too large")
        tooLarge({ try ChatLink.records(.chat(.records(.init(object: 6, version: 3, records: nil)))) }, "chat records")
        XCTAssertEqual(try ChatLink.records(.chat(.records(.init(object: 6, version: 3, records: .init(records: []))))), [])
        tooLarge({ try ChatLink.list(.chat(.list(.init(object: 7, version: 4, list: nil)))) }, "chat list")
        XCTAssertEqual(try ChatLink.list(.chat(.list(.init(object: 7, version: 4, list: .init(chats: [])))))?.chats, [])
        tooLarge({ try ChatLink.catalog(.chat(.catalog(.init(object: 8, version: 5, catalog: nil)))) }, "chat catalog")
        XCTAssertNotNil(try ChatLink.catalog(.chat(.catalog(.init(object: 8, version: 5, catalog: .init(models: []))))))
        // Other kinds are not these values: no refusal, no value.
        XCTAssertNil(try ChatLink.records(.chat(.list(.init(object: 7, version: 4, list: nil)))))
        // Chat text: the helper's sentence shows as the message; an output that merely mentions it stays.
        XCTAssertEqual(ChatLink.shown(why), HelperFailure.tooLarge.message)
        XCTAssertEqual(ChatLink.shown("too_large: a variable in a test log"), "too_large: a variable in a test log")
        XCTAssertEqual(ChatLink.shown("ok\n"), "ok\n")
        // Files: a listing cut to nothing; a listing cut by the helper keeps its entries and says it was cut.
        tooLarge({ try FilesLink.listing(Api.FilesListingUpdate(object: 4, truncated: true), path: "/fixture", hidden: true) }, "files listing")
        let entry = Api.FilesEntry(name: Array("notes.txt".utf8), kind: .file, size: 3, modified: 0)
        let cut = try FilesLink.listing(Api.FilesListingUpdate(object: 4, listing: .init(entries: [entry]), truncated: true), path: "/fixture", hidden: true)
        XCTAssertEqual(cut.entries.map(\.name), ["notes.txt"])
        XCTAssertTrue(cut.truncated)
        XCTAssertEqual(try FilesLink.listing(Api.FilesListingUpdate(object: 4), path: "/fixture", hidden: true).entries.count, 0, "an empty folder")
    }

    /// A host's chat queue of any length reaches the views as at most `ChatLink.queueLimit` rows, the first ones.
    func testAHostsChatQueueIsBounded() {
        var value = Api.ChatValue()
        value.queue = (0..<200_000).map { Api.ChatQueued(id: "q\($0)", revision: 1) }
        let queue = ChatLink.queue(value)
        XCTAssertEqual(queue.count, ChatLink.queueLimit)
        XCTAssertEqual(queue.first?.id, "q0")
    }

    /// A host's logs (any parents, refs and dates) lay out and merge in bounded time; its listings keep single names.
    func testGitLogsAndListingsFromAHostStayBounded() {
        hostile("git.graph", seed: 0x5EED_0007, cases: 60, bound: .seconds(10)) { v in
            v.list(many: 400) { v in
                Api.GitLogCommit(hash: v.key("c"), parents: v.list(many: 80) { $0.key("c") }, subject: v.string(long: 300), date: v.signed(),
                                 refs: v.list(many: 300) { Api.GitRef(name: $0.key("r"), kind: .init(rawValue: $0.int()), current: $0.bool()) })
            }
        } feed: { commits in
            let models = commits.map(GitLink.commit)
            XCTAssertEqual(models.map(\.parents), commits.map(\.parents))
            _ = GitGraph.layout(models, head: models.first?.hash, uncommitted: true)
            _ = GitRefs.merge(models, refs: models.prefix(20).map {
                GitRefRecord(refname: "refs/tags/" + $0.hash, hash: $0.hash, head: false, ref: GitRef(name: $0.hash, kind: .tag, current: false))
            })
        }
        hostile("files.names", seed: 0x5EED_0008, cases: 300) { v in Api.FilesEntry(name: v.bytes(long: 1_100), kind: .init(rawValue: v.int()), size: v.int(), modified: v.signed()) } feed: { entry in
            if FilesLink.named(entry) {
                XCTAssertFalse(entry.name.contains(0x2F) || entry.name.contains(0) || entry.name.count > FilesLink.nameLimit || entry.name.isEmpty)
            }
            _ = FilesFormatting.size(entry.size)
            _ = FilesFormatting.count(entry.size)
        }
    }
}
