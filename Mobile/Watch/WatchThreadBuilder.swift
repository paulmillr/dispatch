import Foundation

/// A conversation as a watch thread page (docs/watch.md, "The page"): what `ChatThreadView` shows, flattened for a small
/// screen. Rows keep the phone's ids (`ChatThreadRow.id`'s form), so the watch's cache keys stay the same across pages;
/// tools stay out, as the phone's thread leaves them to the turn's caption.
@MainActor
enum WatchThreadBuilder {
    /// The most items one page holds, whatever the watch asks.
    static let maximumItems = 200

    /// The page for `session`. `row` is its Agents row (title, folder), `offline` the reason to show while the
    /// conversation is not live when the phone knows better than the session (the phone locked, a host only the phone's
    /// screen can connect).
    static func page(_ session: MobileChatSession, row: ChatConversation?, limit: Int = WatchLimits.threadItems,
                     offline: String? = nil, now: Date = Date()) -> WatchThread {
        let all = items(session, directory: row?.cwd)
        let limit = min(max(limit, 1), maximumItems)
        let (phase, reason) = phase(session, offline: offline)
        var thread = WatchThread(
            key: WatchConversationKey(host: session.key.host.uuidString, node: session.key.node), generated: now,
            title: row?.name ?? session.title ?? session.key.node, agent: session.agentLabel ?? session.agentKey,
            model: session.modelLabel, phase: phase, reason: reason, working: session.working,
            activity: session.activity, workingSince: session.workingSince, items: Array(all.suffix(limit)),
            earlier: all.count > limit || session.hasEarlier, queueStopped: session.queueStopped,
            canStop: session.phase == .verified && session.working, route: route(session), notes: notes(session),
            failure: session.failure)
        for approval in session.approvals where approval.pending.pending {
            if approval.pending.questions != nil {
                thread.questions.append(question(approval))
            } else {
                thread.approvals.append(Self.approval(approval))
            }
        }
        thread.questions += session.questions.filter { !$0.submitted }.map(question)
        thread.queue = session.queueRows.map {
            WatchQueued(id: $0.id, text: $0.text, status: $0.status, canSendNow: session.canSendNow($0) || session.canResend($0))
        }
        return WatchCodec.fit(thread)
    }

    /// Per turn, its displayed items (`ChatTurnSummary.displayed`) as the thread's rows (`MobileTranscript.rows`): the
    /// user's and the agent's messages, Claude's or Pi's thinking until its turn ends on a reply (`ChatThinkingFold`),
    /// notices; no tools. The turn's caption under its last agent message once it ended; the prompt being sent last.
    static func items(_ session: MobileChatSession, directory: String?) -> [WatchItem] {
        var result: [WatchItem] = []
        for turn in session.transcript.turns {
            let displayed = ChatTurnSummary.displayed(turn.items, turnID: turn.id)
            let lastAgent = displayed.lastIndex { $0.kind == .assistant }
            let folded = ChatThinkingFold.folds(displayed, ended: turn.ended)
            for (index, item) in displayed.enumerated() {
                // `MobileTranscript.rows`' id, so a row is the same item on the phone and in every page.
                let id = item.rowID ?? "\(turn.id.utf8.count):\(turn.id):\(item.id)"
                let time = item.source?.time_ms.map { Date(timeIntervalSince1970: Double($0) / 1000) }
                func text(_ kind: WatchItemKind, caption: String? = nil) -> WatchItem {
                    WatchItem(id: id, kind: kind, text: WatchText.plain(item.text), time: time, turn: turn.id, caption: caption)
                }
                switch item.kind {
                case .user:
                    result.append(WatchItem(id: id, kind: .user, text: Self.userText(item), time: time, turn: turn.id,
                                            quote: Self.quote(item)))
                case .assistant:
                    if index == lastAgent, turn.ended != nil {
                        let summary = ChatTurnSummary(turn)
                        var row = text(.agent, caption: summary.caption)
                        row.summary = Self.summary(summary, directory: directory)
                        result.append(row)
                    } else {
                        result.append(text(.agent))
                    }
                case .notice: result.append(text(.notice))
                case .reasoning where item.isNarration && !item.text.isEmpty:
                    if !folded { result.append(text(.thinking)) }
                case .tool, .reasoning: break
                }
            }
        }
        if let prompt = session.optimisticPrompt {
            result.append(WatchItem(id: prompt.id, kind: .user, text: Self.userText(prompt), quote: Self.quote(prompt)))
        }
        return folded(result)
    }

    /// Repeated notices as the phone's rows fold them (`ChatNoticeFold`), the count in the text. The row takes its newest
    /// report's time: a thread is seen through its newest item's (`WatchModel.markSeen`).
    private static func folded(_ items: [WatchItem]) -> [WatchItem] {
        struct Counted { var item: WatchItem; var repeats = 1 }
        return ChatNoticeFold.fold(items.map { Counted(item: $0) }, text: { $0.item.kind == .notice ? $0.item.text : nil }) { first, later in
            first.repeats += 1
            first.item.time = later.item.time ?? first.item.time
        }.map { row in
            var item = row.item
            item.text += ChatNoticeFold.count(row.repeats)
            return item
        }
    }

    /// An ended turn's summary for the card's footnote: its steps and time, and across its patches that applied, the
    /// distinct files and the lines added and removed.
    static func summary(_ summary: ChatTurnSummary, directory: String?) -> WatchTurnSummary {
        var files = Set<String>(), additions = 0, deletions = 0
        for item in summary.steps {
            let step = ChatStep(item, directory: directory)
            guard step.kind == .patch, !step.failed else { continue }
            additions = additions.adding(saturating: step.additions)
            deletions = deletions.adding(saturating: step.deletions)
            files.formUnion(ToolPresentation(item).documents.map(\.path))
        }
        return WatchTurnSummary(steps: summary.steps.count, seconds: summary.duration, files: files.count, additions: additions,
                                deletions: deletions)
    }

    /// A user message's text without a reply's quote (`quote`); one with attachments starts with a line that names them
    /// ("📎 2 images"): the watch shows text only.
    static func userText(_ item: ChatItem) -> String {
        let text = WatchText.plain(ChatReplyQuote.split(item.text)?.body ?? item.text)
        guard !item.attachments.isEmpty else { return text }
        let line = "📎 " + ChatAttachmentSummary.text(item.attachments)
        return text.isEmpty ? line : line + "\n" + text
    }

    /// The words a reply quotes (`ChatReplyQuote.split`: its leading "> " lines), shown as a card on the bubble as the
    /// phone shows it; `userText` is then the rest.
    static func quote(_ item: ChatItem) -> String? {
        ChatReplyQuote.split(item.text).map { WatchText.preview($0.quote) }
    }

    /// Verified is live; detached is offline with the host's problem (or `offline`, the phone's own reason).
    static func phase(_ session: MobileChatSession, offline: String?) -> (WatchPhase, String?) {
        switch session.phase {
        case .verified: return (.live, nil)
        case .opening: return (.opening, nil)
        case .paused(let reason): return (.paused, reason)
        case .detached:
            if let offline { return (.offline, offline) }
            if case .failed(let reason) = session.link { return (.offline, reason) }
            return (.offline, session.linkProblem)
        }
    }

    static func route(_ session: MobileChatSession) -> WatchRoute {
        switch session.route(steer: false) {
        case .prompt, .steer: .send
        case .queue: .queue
        case .outbox: .outbox
        }
    }

    /// `ChatThreadView.notices` but the paused reason and the failure (the page's own `reason` and `failure`).
    static func notes(_ session: MobileChatSession) -> [String] {
        var notes: [String] = []
        if session.approvalInTerminal, session.phase == .verified {
            notes.append("Codex is asking for approval in its terminal. To get its approvals here, pick Trust all under “Hooks need review” there.")
        }
        if session.phase == .verified, !session.terminalAttached {
            notes.append("Attaching the terminal… messages wait in the queue until it shows.")
        }
        if let result = session.commandResult {
            notes.append(result.title + (result.text.isEmpty ? "" : "\n" + result.text))
        }
        return notes
    }

    static func approval(_ approval: MobileChatSession.Approval) -> WatchApproval {
        let presentation = approval.interaction.approvalPresentation
        let choices = MobileChatSession.choices(for: approval.interaction).map { choice in
            let role: WatchChoiceRole = switch choice.role {
            case .allow: .allow
            case .deny: .deny
            case .session: .session
            }
            return WatchChoice(index: choice.index, label: choice.label, role: role)
        }
        return WatchApproval(id: approval.interaction.id, title: presentation.text, detail: presentation.code,
                             arrived: approval.arrived, choices: choices, verb: verb(approval.interaction))
    }

    /// What the approval's code block is, as `approvalPresentation` picks it: a command runs, a URL is fetched; a file
    /// or a pattern says the approval's own words (a path may be read or written).
    static func verb(_ interaction: HelperChat.Interaction) -> WatchApprovalVerb? {
        guard let question = interaction.questions.first else { return nil }
        let operation = question.text.isEmpty ? question.header : interaction.operation ?? question.text
        guard let object = ToolPresentation.json(operation) as? [String: Any] else { return nil }
        if ToolPresentation.command(object["command"] ?? object["cmd"]) != nil { return .run }
        if object["url"] is String { return .fetch }
        return nil
    }

    /// A question form (an approval with `ClaudeQuestions`): the phone's form offers only its options.
    static func question(_ approval: MobileChatSession.Approval) -> WatchQuestion {
        WatchQuestion(id: approval.interaction.id, blocking: approval.interaction.blocking, arrived: approval.arrived,
                      parts: approval.interaction.questions.map { question in
                          WatchQuestion.Part(id: question.id, header: question.header, text: question.text,
                                             options: options(question.options.map { ($0.label, $0.detail) }),
                                             multiple: question.multiple, custom: false, secret: question.secret)
                      })
    }

    /// A side question (`ChatSideQuestion`): options, a typed answer where it allows one, secret parts marked.
    static func question(_ question: ChatSideQuestion) -> WatchQuestion {
        WatchQuestion(id: question.id, blocking: question.blocking, parts: question.questions.map { part in
            WatchQuestion.Part(id: part.id, header: part.header, text: part.question,
                               options: options((part.options ?? []).map { ($0.label, $0.description) }),
                               multiple: part.multiple, custom: part.allowsCustom, secret: part.isSecret)
        })
    }

    private static func options(_ options: [(label: String, detail: String?)]) -> [WatchOption] {
        options.enumerated().map { index, option in
            WatchOption(index: index, label: option.label,
                        detail: option.detail.flatMap { $0.isEmpty ? nil : WatchText.clip($0, to: WatchLimits.line) })
        }
    }
}
