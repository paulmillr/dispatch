import Foundation

/// One conversation's transcript on the phone: the helper's records merged with the Mac's rules (`ChatTranscript`, shared
/// with `ChatSession`), in the Mac's record loop (`ChatCoordinator.receiveHelper` and `apply`): a page merges as one
/// historical batch, live records one by one.
struct MobileTranscript {
    private(set) var transcript = ChatTranscript()
    var turns: [ChatTurn] { transcript.turns }
    /// The turn the latest live start opened (a later prompt may steer it without another start).
    private(set) var activeTurnID: String?
    /// Counts changes. Each one starts a new `memo`, so a copy taken before it keeps the rows it showed and never sees
    /// this one's.
    private(set) var revision = 0 { didSet { memo = Memo() } }
    /// The rows of this revision once built (`rows`), shared by copies until one changes.
    private var memo = Memo()
    /// Each ended turn's summary by the turn's own revision, shared by every revision and copy of this transcript (a
    /// summary is the turn's content's, whoever asks).
    private let summaries = Summaries()

    var isEmpty: Bool { transcript.isEmpty }

    init() {}

    /// A transcript saved on the phone (`ChatHistoryArchive`): its turns and merge state as they were kept, so a page
    /// read later merges into them as into the live one.
    init(saved: ChatTranscript) { transcript = saved }

    /// The turns and merge state, for the phone's saved copy.
    var saved: ChatTranscript { transcript }

    /// Applies helper records. `historical`: a page (no live delivery state); `earlier`: an older page, prepended.
    /// `prepare` sees every item that is not from an earlier page before it is merged; `arrived` hears the row id of
    /// each reply a live record added, and whether it is complete (the typed reveal). Returns what was applied.
    @discardableResult
    mutating func apply(_ records: [HelperChat.Record], historical: Bool, earlier: Bool = false,
                        now: Date = Date(), prepare: (ChatItem, String) -> ChatItem = { item, _ in item },
                        arrived: (String, _ completed: Bool) -> Void = { _, _ in }) -> [Applied] {
        var applied: [Applied] = []
        var batch: [ChatRecord] = []
        func merge(_ item: ChatItem, from record: ChatRecord) {
            if historical {
                batch.append(ChatRecord(key: record.key, turnID: record.turnID, date: record.date, action: .item(item),
                                        fileOffset: record.fileOffset))
            } else {
                let insertion = transcript.insert(item, turnID: record.turnID, at: record.date, fileOffset: record.fileOffset)
                if insertion.added, item.kind == .assistant { arrived(item.row(in: record.turnID), item.completed) }
            }
        }
        for record in transcript.index.decode(records, historical: historical, earlier: earlier, now: now)
        where transcript.index.seen.insert(record.key).inserted {
            switch record.action {
            case .started:
                if historical { batch.append(record) } else { transcript.turn(record.turnID, at: record.date, fileOffset: record.fileOffset) }
                if !earlier { activeTurnID = record.turnID }
                applied.append(.started(record.turnID))
            case .ended:
                if historical { batch.append(record) } else {
                    let index = transcript.turn(record.turnID, at: record.date, fileOffset: record.fileOffset)
                    guard transcript.turns[index].finish(record) else { continue }
                }
                applied.append(.ended(record.turnID))
            case .item(let item):
                // A live user record can confirm the prompt shown while it was sent (ChatCoordinator.apply).
                let item = earlier ? item : prepare(item, record.turnID)
                merge(item, from: record)
                applied.append(.item(item, turn: record.turnID))
            case .commandOutput(let text) where !historical && !earlier:
                applied.append(.output(text))
            case .commandOutput: break
            }
        }
        if historical { transcript.mergeHistorical(batch) }
        revision += 1
        return applied
    }

    enum Applied {
        case started(String)
        case ended(String)
        case item(ChatItem, turn: String)
        /// What a native command printed (`output` records, Claude's shell mode): the command's result, not a row.
        case output(String)

        /// The thread shows it at once rather than with the records after it (`MobileChatSession.presentSoon`): a
        /// turn's start or end, and the user's own message.
        var presentsAtOnce: Bool {
            switch self {
            case .started, .ended: true
            case .item(let item, _): item.kind == .user
            case .output: false
            }
        }
    }

    /// Makes room for a page that reads this conversation again, as the Mac does (`ChatTranscript.gone`): only what it
    /// proves gone leaves, and its records then merge into the rest. False: it shares nothing, and the history goes (`clear`).
    mutating func readAgain(_ records: [HelperChat.Record], reachesStart: Bool, running: String?) -> Bool {
        guard let gone = ChatTranscript.gone(from: turns, in: records, reachesStart: reachesStart, running: running) else { return false }
        guard let left = ChatTranscript.drop(gone.turns, items: gone.items, turns: &transcript.turns, index: &transcript.index) else { return true }
        if let activeTurnID, left.contains(activeTurnID) { self.activeTurnID = nil }
        revision += 1
        return true
    }

    /// A transcript replaced in place (a Pi tree switch, `replace` records): the history goes, identity stays.
    mutating func clear() { self = MobileTranscript() }

    /// Whether `records` (a page of this conversation) continue what is here: one of its items is an item shown here,
    /// by the record's native id. A page that shares nothing may lie after a gap (more was written than one page
    /// holds), which merging would order wrongly.
    func overlaps(_ records: [HelperChat.Record]) -> Bool {
        guard !isEmpty, !records.isEmpty else { return false }
        let ids = Set(records.lazy.filter { ChatItem.Kind(rawValue: $0.kind) != nil }.map(\.id))
        return turns.contains { turn in turn.items.contains { item in ids.contains(item.source?.id ?? item.id) } }
    }

    /// About how much memory the transcript holds, for a bound (`ChatTranscriptStore`), not a measurement: each item's
    /// record whole (texts, tool output blocks, diffs, the tool's input and nested records), the item's own texts
    /// only where it has no record (an item takes its strings from its record and shares their storage), its
    /// attachments with their thumbnails, a fixed share per item and turn, and the merge index's keys and positions.
    var estimatedBytes: Int {
        var bytes = transcript.index.seen.reduce(0) { $0 + 32 + $1.utf8.count }
        bytes += (transcript.index.itemDates.count + transcript.index.itemOffsets.count) * 96
        for turn in turns {
            bytes += 128 + turn.id.utf8.count
            for item in turn.items {
                bytes += 384 + item.id.utf8.count + (item.rowID?.utf8.count ?? 0)
                if let source = item.source {
                    bytes += source.estimatedBytes
                } else {
                    bytes += item.text.utf8.count + item.output.utf8.count + item.title.utf8.count
                        + (item.patch?.documents.reduce(0) { $0 + $1.diff.utf8.count + $1.path.utf8.count } ?? 0)
                }
                for attachment in item.attachments {
                    bytes += 128 + attachment.name.utf8.count + (attachment.path?.utf8.count ?? 0) + (attachment.thumbnail?.count ?? 0)
                }
            }
        }
        return bytes
    }

    /// A tool whose full output `chat.tools` returned: the same id merges into its row.
    mutating func replaceTool(_ record: HelperChat.Record) {
        guard case .item(let item)? = record.display?.action else { return }
        for index in transcript.turns.indices {
            if let row = transcript.turns[index].items.firstIndex(where: { $0.id == item.id || $0.source?.id == item.id }) {
                var updated = transcript.turns[index].items[row]
                updated.output = item.output
                updated.source = record
                transcript.turns[index].items[row] = updated
                revision += 1
                return
            }
        }
    }
}

// MARK: What the thread shows

/// One row of the thread (M4a): bubbles are text only; tools, reasoning and turn markers become captions and steps.
struct ChatThreadRow: Identifiable, Equatable {
    enum Kind: Equatable {
        case user
        /// An agent message; `summary` is set on the last one of an ended turn.
        case agent(summary: ChatTurnSummary?)
        /// The agent's thoughts since the message above, in one bubble (`ChatThoughtBubble`).
        case thoughts(ChatThoughts)
        case notice
    }
    let id: String
    let kind: Kind
    let item: ChatItem
    let turnID: String
    /// When the record says it was written (nil for records read without times).
    let time: Date?
    /// How many adjacent notices with this text the row stands for (`ChatNoticeFold`).
    var repeats = 1
    /// The agent's thoughts, not something it wrote to the user.
    var isThoughts: Bool { if case .thoughts = kind { true } else { false } }
    /// What a notice row draws.
    var noticeText: String { item.text + ChatNoticeFold.count(repeats) }
}

/// The thoughts under one message, oldest first.
struct ChatThoughts: Equatable {
    var items: [ChatItem]
    /// The open turn's newest work: its last thought is the current one.
    var current: Bool
    /// From the message (or the turn's start) to the last step under it; nil without times.
    var elapsed: TimeInterval?
}

extension MobileTranscript {
    /// A revision's rows, built once. Main actor only, as the transcript is.
    final class Memo: @unchecked Sendable {
        var rows: [ChatThreadRow]?
    }

    /// Ended turns' summaries by the turn's id and its own revision (`ChatTurn.presentationRevision`, new with any
    /// change to its items or end): a later revision reuses the summary of every turn that did not change.
    final class Summaries: @unchecked Sendable {
        var byTurn: [String: (revision: UUID, summary: ChatTurnSummary)] = [:]
    }

    /// How many times rows and turn summaries were built (checks: `ChatThreadUpdatesTests`).
    nonisolated(unsafe) static var rowBuilds = 0
    nonisolated(unsafe) static var summaryBuilds = 0

    /// The thread's rows in order. A turn's caption goes under its last agent message once the turn has ended. Built once
    /// per revision however often a pass reads them.
    var rows: [ChatThreadRow] {
        if let rows = memo.rows { return rows }
        let rows = buildRows()
        memo.rows = rows
        return rows
    }

    /// The turn's summary, kept while the turn is unchanged.
    private func summary(_ turn: ChatTurn) -> ChatTurnSummary {
        if let known = summaries.byTurn[turn.id], known.revision == turn.presentationRevision { return known.summary }
        Self.summaryBuilds += 1
        let summary = ChatTurnSummary(turn)
        summaries.byTurn[turn.id] = (turn.presentationRevision, summary)
        return summary
    }

    private func buildRows() -> [ChatThreadRow] {
        Self.rowBuilds += 1
        var rows: [ChatThreadRow] = []
        // Only the turns still here keep a summary.
        if summaries.byTurn.count > turns.count {
            let ids = Set(turns.map(\.id))
            summaries.byTurn = summaries.byTurn.filter { ids.contains($0.key) }
        }
        let loans = ChatTurnLoan.all(turns)
        for (turn, loan) in zip(turns, loans) {
            // The steps' own shaping (`ChatTurnSummary.displayed`) is not needed: tools are no rows here.
            let blocks = ChatTurnBlock.blocks(turn.items, lent: loan.lends)
            let lastAgent = blocks.lastIndex { $0.message?.kind == .assistant }
            for (index, block) in blocks.enumerated() {
                let last = index == blocks.count - 1
                defer {
                    if let thoughts = thoughts(block, in: turn, last: last, borrowed: last ? loan.borrows.map { turns[$0] } : []) { rows.append(thoughts) }
                }
                guard let item = block.message else { continue }
                let kind: ChatThreadRow.Kind = switch item.kind {
                case .user: .user
                case .assistant: .agent(summary: index == lastAgent && turn.ended != nil ? summary(turn) : nil)
                case .notice, .tool, .reasoning: .notice
                }
                rows.append(.init(id: item.row(in: turn.id), kind: kind, item: item, turnID: turn.id,
                                  time: item.source?.time_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) }))
            }
        }
        return ChatNoticeFold.fold(rows, text: { $0.kind == .notice ? $0.item.text : nil }) { first, _ in first.repeats += 1 }
    }

    /// The thoughts of a block's steps, and of the first steps of the turns that go on with it (`ChatTurnLoan`).
    private func thoughts(_ block: ChatTurnBlock, in turn: ChatTurn, last: Bool, borrowed: [ChatTurn]) -> ChatThreadRow? {
        func date(_ item: ChatItem?) -> Date? { item?.source?.time_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) } }
        func began(_ turn: ChatTurn) -> Date? { turn.started.timeIntervalSince1970 > 0 ? turn.started : nil }
        // Each turn's steps from its own start: the time between two turns is nobody's work.
        var parts = [(turn: turn, steps: block.steps, start: block.message == nil ? began(turn) : date(block.message))]
        parts += borrowed.map { ($0, ChatTurnLoan.steps($0.items), began($0)) }
        parts.removeAll { $0.steps.isEmpty }
        let items = parts.flatMap { part in part.steps.filter { $0.kind == .reasoning }.map { (item: $0, turn: part.turn.id) } }
        guard let first = items.first, let newest = parts.last else { return nil }
        let spent = parts.map { part in part.start.flatMap { start in date(part.steps.last).map { $0.timeIntervalSince(start) } } }
        // The open turn's newest work: nothing written after these steps.
        let current = last && newest.turn.id == openTurn?.id && newest.turn.items.last(where: \.isShown)?.isStep == true
            && (borrowed.isEmpty || !newest.turn.items.contains { !$0.isStep })
        return .init(id: "thoughts:" + first.item.row(in: first.turn),
                     kind: .thoughts(.init(items: items.map(\.item), current: current,
                                           elapsed: spent.contains { $0 == nil } ? nil : spent.reduce(0) { $0 + ($1 ?? 0) })),
                     item: first.item, turnID: turn.id, time: date(first.item))
    }

    /// The live turn: the active one while it has not ended.
    var openTurn: ChatTurn? {
        guard let id = activeTurnID, let turn = turns.last(where: { $0.id == id }), turn.ended == nil else { return nil }
        return turn
    }

    /// The checklist the agent works through in the live turn (the Mac's `ChatSession.workingChecklist`).
    var workingChecklist: ChatChecklist? {
        guard let open = openTurn, let index = turns.lastIndex(where: { $0.id == open.id }) else { return nil }
        return ChatChecklist(workedOnIn: turns[...index])
    }

    /// The newest agent message, or the error in its place (the Agents preview, M3a).
    var lastAgentItem: ChatItem? {
        turns.reversed().lazy.compactMap { $0.items.last { $0.kind == .assistant || $0.isError } }.first
    }

    /// The latest presented activity. Persisting a completed turn is not new activity.
    var lastActivity: Date? { activity(includingDurableEnd: false) }

    /// A seen marker must also cover the turn's durable completion: `chat.list` uses it for `reply_ms`.
    var readThrough: Date? { activity(includingDurableEnd: true) }

    private func activity(includingDurableEnd: Bool) -> Date? {
        turns.reversed().lazy.compactMap { turn in
            let items = turn.items.compactMap { $0.source?.time_ms }.max().map { Date(timeIntervalSince1970: Double($0) / 1000) }
            let end = turn.ended.flatMap { $0.timeIntervalSince1970 > 0 ? $0 : nil }
            let durable = includingDurableEnd ? turn.durableEnd.flatMap { $0.timeIntervalSince1970 > 0 ? $0 : nil } : nil
            let ended = end.map { max($0, durable ?? $0) } ?? durable
            if let items, let ended { return max(items, ended) }
            return items ?? ended ?? (turn.started.timeIntervalSince1970 > 0 ? turn.started : nil)
        }.first
    }

    /// The turn holding `item` (message details).
    func turn(containing rowID: String) -> ChatTurn? {
        turns.first { turn in turn.items.contains { $0.row(in: turn.id) == rowID } }
    }
}

extension ChatThreadRow: Hashable {
    func hash(into hasher: inout Hasher) { hasher.combine(id) }
}

extension HelperChat.Record {
    /// About what the record holds in memory (`MobileTranscript.estimatedBytes`): its texts, blocks, diffs, patch state
    /// and tool (its input, summary, read and search paths, shell command, and the records nested in it).
    var estimatedBytes: Int {
        var bytes = 256 + id.utf8.count + (turn?.utf8.count ?? 0) + kind.utf8.count + text.utf8.count + title.utf8.count
            + output.utf8.count + (patch?.utf8.count ?? 0)
        for block in blocks {
            bytes += 64 + (block.text?.utf8.count ?? 0) + (block.language?.utf8.count ?? 0) + (block.path?.utf8.count ?? 0)
        }
        for document in documents {
            bytes += 64 + document.path.utf8.count + document.diff.utf8.count + (document.workdir?.utf8.count ?? 0)
        }
        if let tool {
            bytes += 256 + tool.title.utf8.count + tool.summary.utf8.count + tool.input.utf8.count + tool.kind.utf8.count
                + (tool.directory?.utf8.count ?? 0) + (tool.confirmed_result?.utf8.count ?? 0)
                + (tool.read?.path.utf8.count ?? 0) + (tool.shell?.command.utf8.count ?? 0)
                + (tool.search.map { $0.pattern.utf8.count + ($0.paths + $0.filters).reduce(0) { $0 + $1.utf8.count } } ?? 0)
            bytes += tool.children.reduce(0) { $0 + $1.estimatedBytes }
        }
        return bytes
    }
}
