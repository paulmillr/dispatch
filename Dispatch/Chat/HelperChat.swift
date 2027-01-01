import DispatchCore
import DispatchLink
import DispatchWire
import Foundation

/// The common chat wire. Native transcript and control formats stay in the helper.
@MainActor
final class HelperChat {
  struct Route: Equatable {
    let terminal: UInt64
    var session: String?
  }

  enum Answer: Equatable {
    case options([Int])
    case text(String)
    case skip
  }

  /// The agent session a terminal runs: its session, transcript and process (pid, start [seconds, microseconds],
  /// executable).
  struct Binding: Codable, Equatable, Sendable {
    let session: String
    let transcript: String?
    let pid: UInt64?
    let start: [UInt64]?
    let executable: String?
  }

  struct Record: Codable, Equatable, Sendable {
    let id: String
    let turn: String?
    let kind: String
    let text: String
    let title: String
    let output: String
    let blocks: [Block]
    let completed: Bool
    let exit_code: Int32?
    let patch: String?
    let time_ms: Int64?
    var documents: [Document]
    var tool: Tool?
    let inline_reasoning: Bool
    var activity_ms: Int64? = nil

    var display: ChatRecord? { display(at: Date(timeIntervalSince1970: 0)) }

    /// Claude's shell mode writes `!ls` as `<bash-input>ls</bash-input>`: shown as typed.
    static func shellInput(_ text: String) -> String? {
      let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
      guard trimmed.hasPrefix("<bash-input>"), trimmed.hasSuffix("</bash-input>") else { return nil }
      return "!" + trimmed.dropFirst("<bash-input>".count).dropLast("</bash-input>".count)
    }

    /// …and its output as `<bash-stdout>…</bash-stdout><bash-stderr>…</bash-stderr>`: the text, stderr after stdout.
    static func shellOutput(_ text: String) -> String? {
      let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
      guard trimmed.hasPrefix("<bash-stdout>") || trimmed.hasPrefix("<bash-stderr>") else { return nil }
      func element(_ tag: String) -> String? {
        guard let start = trimmed.range(of: "<\(tag)>"), let end = trimmed.range(of: "</\(tag)>", range: start.upperBound..<trimmed.endIndex)
        else { return nil }
        return String(trimmed[start.upperBound..<end.lowerBound])
      }
      let parts = [element("bash-stdout"), element("bash-stderr")].compactMap { $0 }.filter { !$0.isEmpty }
      guard trimmed.hasSuffix("</bash-stdout>") || trimmed.hasSuffix("</bash-stderr>") else { return nil }
      return parts.joined(separator: "\n")
    }

    private static let taskReports = [
      ("Background command \"", "Background", "apple.terminal"), ("Agent \"", "Agent", "person.2"),
      ("Monitor event: \"", "Monitor", "waveform.path.ecg"), ("Monitor \"", "Monitor", "waveform.path.ecg"),
    ]

    /// A notice about a background task, finished or not: work the agent left running woke it.
    var reportsTask: Bool { kind == "notice" && Self.taskReports.contains { text.hasPrefix($0.0) } }

    /// What a background task's report says (`Background command "make" completed (exit code 0)`, `Agent "Review"
    /// finished`, `Monitor event: "Build failed"`), as the step both apps show it as; nil for any other notice. An
    /// agent still "waiting on its own background work" reports that over and over: it stays a notice, which folds
    /// (`ChatNoticeFold`).
    static func taskReport(_ text: String) -> (tool: Tool, exitCode: Int?)? {
      guard let (prefix, title, symbol) = taskReports.first(where: { text.hasPrefix($0.0) }),
        let quote = text.lastIndex(of: "\""), quote >= text.index(text.startIndex, offsetBy: prefix.count)
      else { return nil }
      let name = text[text.index(text.startIndex, offsetBy: prefix.count)..<quote]
      var outcome = text[text.index(after: quote)...].trimmingCharacters(in: .whitespacesAndNewlines)
      guard !outcome.hasPrefix("is ") else { return nil }
      var exitCode: Int?
      // "completed (exit code 0)", "failed with exit code 1": the step shows a failure's code itself.
      if let code = outcome.range(of: "exit code ") {
        exitCode = Int(outcome[code.upperBound...].prefix { $0.isNumber || $0 == "-" })
        if exitCode != nil, let word = outcome.split(separator: " ").first { outcome = String(word) }
      }
      let summary = [String(name), outcome].filter { !$0.isEmpty }.joined(separator: " · ")
      return (Tool(kind: "tool", title: title, symbol: symbol, summary: summary, input: "", language: "text", directory: nil,
                   failed: outcome.hasPrefix("failed"), read: nil, search: nil, shell: nil, children: [], orchestration: false,
                   patch: false, confirmed_result: nil, additions: 0, deletions: 0), exitCode)
    }

    /// What a provider's error says, from the status and JSON an agent passed on whole (`429: {"message":"Provider returned
    /// error","metadata":{"raw":"… is temporarily rate-limited upstream. …","retry_after_seconds":26}}`): the status, the
    /// first sentence of the most specific message and when to try again. Nil for text without such JSON.
    static func providerError(_ text: String) -> String? {
      // Codex goes on after it with the address and request it was for.
      guard text.utf8.count <= 65_536, let brace = text.firstIndex(of: "{"), let end = text.lastIndex(of: "}"), brace < end,
        let json = object(String(text[brace...end])),
        let said = providerMessage(json)
      else { return nil }
      let words = said.split(whereSeparator: \.isWhitespace).joined(separator: " ")
      var message = String((words.range(of: ". ").map { words[..<$0.lowerBound] } ?? words[...]).prefix(300))
      if let last = message.last, !".!?".contains(last) { message += "." }
      if let seconds = retryAfter(json) { message += " Retry after \(seconds) s." }
      let status = text[..<brace].trimmingCharacters(in: CharacterSet(charactersIn: ":").union(.whitespacesAndNewlines))
      return (status.isEmpty ? "" : status + " · ") + message
    }

    /// Before an error in a preview, in the helper's rows (`ERROR_MARK`) and the app's own.
    static let errorMark = "⚠ "

    private static func object(_ text: String) -> [String: Any]? {
      (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any]
    }

    /// The provider's own words before the router's ("Provider returned error"), each of which may be JSON again.
    private static func providerMessage(_ json: [String: Any], depth: Int = 0) -> String? {
      guard depth < 4 else { return nil }
      if let error = json["error"] as? [String: Any], let said = providerMessage(error, depth: depth + 1) { return said }
      for value in [(json["metadata"] as? [String: Any])?["raw"], json["message"], json["error"], json["detail"]] {
        guard let said = value as? String, !said.isEmpty else { continue }
        if let inner = object(said) {
          if let said = providerMessage(inner, depth: depth + 1) { return said }
        } else { return said }
      }
      return nil
    }

    private static func retryAfter(_ json: [String: Any]) -> Int? {
      let error = json["error"] as? [String: Any] ?? json
      let seconds = ((error["metadata"] as? [String: Any])?["retry_after_seconds"] ?? error["retry_after_seconds"]) as? Double
      return seconds.flatMap { $0 > 0 && $0 < 1_000_000 ? Int($0.rounded(.up)) : nil }
    }

    /// A tool's call and its result can be separate records under one id, and
    /// only the call carries the presentation. Keep it whichever lands last.
    func filled(from other: Record) -> Record {
      var record = self
      if record.tool == nil { record.tool = other.tool }
      if record.documents.isEmpty { record.documents = other.documents }
      return record
    }

    func display(at date: Date) -> ChatRecord? {
      let action: ChatRecord.Action
      switch kind {
      case "turn_started": action = .started
      case "turn_ended": action = .ended
      // What a native command printed: the pending command's result, never a chat row.
      case "output": action = .commandOutput(text)
      // Claude's shell mode records what a `!` command printed as a user message in markup: the same result.
      case "user" where Self.shellOutput(text) != nil: action = .commandOutput(Self.shellOutput(text) ?? "")
      // A background task's report is a step of the turn it started; opened, it shows the whole report.
      case "notice" where Self.taskReport(text) != nil:
        let report = Self.taskReport(text)
        var item = ChatItem(id: id, kind: .tool, text: "", title: report?.tool.title ?? "", output: text, completed: true,
                            exitCode: report?.exitCode)
        var source = self
        source.tool = report?.tool
        item.source = source
        action = .item(item)
      default:
        guard let kind = ChatItem.Kind(rawValue: kind) else { return nil }
        var item = ChatItem(
          id: id, kind: kind, text: kind == .user ? Self.shellInput(text) ?? text : text, title: title,
          output: output, completed: completed, exitCode: exit_code.map(Int.init))
        item.source = self
        // The error whole is the notice's output: opened, it shows it.
        if kind == .notice, let said = Self.providerError(text) { item.text = said; item.output = text }
        item.directory = tool?.directory
        if kind == .user { item.attachments = attachments }
        if !documents.isEmpty {
          item.patch = ChatPatch(
            documents: documents.map {
              ToolDocument(path: $0.path, diff: $0.diff, workingDirectory: $0.workdir)
            },
            state: patch.flatMap(ChatPatch.State.init(rawValue:))
              ?? (completed ? (exit_code == nil || exit_code == 0 ? .completed : .failed) : .generating))
        }
        action = .item(item)
      }
      // Keep native event identity and a content revision, so the row merger
      // can replace a partial result with its completion.
      let encoder = JSONEncoder()
      encoder.outputFormatting = .sortedKeys
      let key = ChatRecord.contentKey((try? encoder.encode(self)) ?? Data())
      return ChatRecord(
        key: "\(key):\(id)", turnID: turn ?? "history",
        date: (activity_ms ?? time_ms).map { Date(timeIntervalSince1970: Double($0) / 1000) } ?? date,
        action: action, durableEnd: activity_ms.flatMap { _ in time_ms }.map { Date(timeIntervalSince1970: Double($0) / 1000) })
    }
  }

  struct Page: Sendable {
    let records: [Record]
    let earlier: String?
    /// What the transcript says about its conversation (an archive's title).
    let state: State?
    /// The read itself; nil where the reply has none (a live chat's replaced records).
    let snapshot: Snapshot?
    struct Snapshot: Sendable {
      /// The transcript has no conversation metadata yet (an agent before its first save).
      let awaiting_creation: Bool
      /// A fresh read of the file (first, or the file was replaced), not records appended since the last.
      let initial: Bool
    }
  }

  struct Queued: Decodable, Equatable, Sendable {
    struct Preview: Decodable, Equatable, Sendable {
      let kind: String
      let text: String?
      let type: String?
    }
    let id: String
    let mode: String
    let revision: UInt64
    let preview: [Preview]
    let editable: Bool
    let editing: Bool
    let paused: String?
    let error: HelperFailure?

    /// Same text the old queue row showed: one line per input, attachments by type.
    var text: String { preview.map { $0.text ?? "[\($0.type ?? "attachment")]" }.joined(separator: "\n") }

    /// What was typed, without the attachment previews `text` names by type.
    var typedText: String { preview.filter { $0.kind != "attachment" }.compactMap(\.text).joined(separator: "\n") }

    /// The attachments the preview names (`{kind: "attachment", type}`), as chips without a path.
    var previewAttachments: [ChatAttachment] {
      preview.enumerated().compactMap { index, entry in
        guard entry.kind == "attachment" else { return nil }
        let kind: ChatAttachment.Kind = (entry.type ?? "").localizedCaseInsensitiveContains("image") ? .image : .file
        return ChatAttachment(id: "\(id)#\(index)", name: ChatAttachment.untitled(kind), kind: kind, size: 0, path: nil)
      }
    }
  }

  struct Document: Codable, Equatable, Sendable {
    let path: String
    let kind: String?
    let diff: String
    let workdir: String?
  }

  struct Block: Codable, Equatable, Sendable {
    let kind: String
    let language: String?
    let text: String?
    let path: String?

    var display: ToolOutput.Block {
      switch kind {
      case "markdown": .init(kind: .markdown, text: text ?? "")
      case "attachment": .init(kind: .attachment, text: path ?? "")
      default: .init(kind: .code(language ?? "text"), text: text ?? "")
      }
    }
  }

  struct Tool: Codable, Equatable, Sendable {
    struct Read: Codable, Equatable, Sendable {
      struct Selection: Codable, Equatable, Sendable {
        let kind: String
        let start: Int?
        let end: Int?
        let count: Int?
      }
      let path: String
      let selection: Selection
      let source: Bool
    }
    struct Search: Codable, Equatable, Sendable {
      let pattern: String
      let paths: [String]
      let filters: [String]
      let standard_input: Bool
    }
    struct Shell: Codable, Equatable, Sendable {
      let command: String
      let kind: String
      let swift_tests: Bool
    }
    let kind: String
    let title: String
    let symbol: String
    let summary: String
    let input: String
    let language: String
    let directory: String?
    let failed: Bool
    let read: Read?
    let search: Search?
    let shell: Shell?
    let children: [Record]
    let orchestration: Bool
    let patch: Bool
    let confirmed_result: String?
    let additions: Int
    let deletions: Int
  }

  struct Installation {
    struct Edit: Identifiable {
      let path: String
      let before: Data?
      let after: Data?
      let backup: String?
      var id: String { path }
    }
    let edits: [Edit]
    let restart: Bool
    /// Absent from older helpers.
    let installed: Bool?
    let optional: Bool?
    let reload: String?
    let trust: String?
    /// Core-derived: off, restart (an agent predates the install) or ready.
    let status: String?
  }

  #if canImport(AppKit)
  /// Audits (`enabled` nil) or installs/removes one harness integration on a helper's host, for the
  /// account or (`terminal`) for the agent running there, in its own config root (core 87af25a7);
  /// nil when that host's helper does not list the harness.
  static func setup(
    _ endpoint: HelperWorkspace.Endpoint, key: String, enabled: Bool?, terminal: UInt64?
  ) async throws -> Installation? {
    guard let route = ChatLink.route(endpoint) else { throw HelperFailure(code: "unavailable", message: "The host is not connected.") }
    guard try await ChatLink.launches(route: route).contains(where: { $0.key == key }) else { return nil }
    return try await ChatLink.setup(route: route, key: key, enabled: enabled, terminal: terminal)
  }
  #endif

  struct History {
    let terminal: UInt64
    let binding: HelperChat.Binding
    let session: String
    let key: String
    let label: String
    let commands: [String]
    let native_queue: Bool
    let state: State?
    let state_error: HelperFailure?
    let records: [Record]
    let earlier: String?
    let history_pending: Bool
  }

  struct State: Sendable {
    var version: String? = nil
    let busy: Bool
    var activity: String? = nil
    var model: String? = nil
    var model_label: String? = nil
    var effort: String? = nil
    /// The harness's token usage and goal.
    var usage: Api.ChatUsage? = nil
    var goal: Api.ChatGoal? = nil
    var draft: String? = nil
    var attention: String? = nil
    /// The native conversation tree's leaf the agent is at (pi's), when it says one.
    var leaf: String? = nil
    var dialog: String? = nil
    /// Native session title (absent from older helpers).
    var title: String? = nil
    /// The agent is compacting its context (its own caption, as the terminal shows it).
    let compacting: Bool
    /// The agent's service tier ("priority" is Codex's /fast), when it reports one.
    var service_tier: String? = nil
    var mode: String? = nil
    /// Running subagents, oldest first; they can outlive their turn (absent from older helpers).
    var agents: [Agent]? = nil
    /// Running background shells, oldest first; absent while none runs and from older helpers.
    var shells: [Shell]? = nil
  }

  /// One running background shell (Claude: a Bash call sent to the background, until its task notification).
  typealias Shell = Api.ChatBackgroundShell

  /// One running subagent, identified by the helper's stable id.
  struct Agent: Decodable, Sendable, Equatable {
    let id: String
    let kind: String
    /// The task its parent gave it; nil until the helper read it, and for agents that keep none.
    var name: String? = nil
    /// Input, output and cache-creation tokens so far; nil when the helper cannot count them.
    var tokens: UInt64? = nil
    /// When it started, in the host's Unix milliseconds; nil when the helper has no time for it.
    var started_ms: UInt64? = nil

    enum CodingKeys: String, CodingKey { case id, kind, name, tokens, started_ms }

    init(id: String, kind: String, name: String? = nil, tokens: UInt64? = nil, started_ms: UInt64? = nil) {
      self.id = id; self.kind = kind; self.name = name; self.tokens = tokens; self.started_ms = started_ms
    }

    init(from decoder: any Decoder) throws {
      let fields = try decoder.container(keyedBy: CodingKeys.self)
      self.init(id: try fields.decode(String.self, forKey: .id), kind: try fields.decode(String.self, forKey: .kind),
                name: try? fields.decodeIfPresent(String.self, forKey: .name),
                tokens: try? fields.decodeIfPresent(UInt64.self, forKey: .tokens),
                started_ms: try? fields.decodeIfPresent(UInt64.self, forKey: .started_ms))
    }
  }

  struct Choice: Decodable, Sendable {
    let id: String
    let label: String
    let detail: String?
  }

  struct Question: Decodable, Sendable {
    let id: String
    let header: String
    let text: String
    let secret: Bool
    let options: [Choice]
    let multiple: Bool
    let custom: Bool
    /// Complete presentation (e.g. an approval operation as a code block); absent from older helpers.
    let blocks: [Block]?
  }

  struct Interaction: Decodable, Sendable {
    let id: String
    let key: String?
    let approval: Bool
    let blocking: Bool
    let questions: [Question]
    /// The turn and tool record it belongs to (Record.turn / Record.id); absent when the producer can't tell.
    let turn: String?
    let record: String?

    /// The tool card an approval shows: built from the request (the tool and its input; an approval's text is
    /// "<tool>\n<input>"), preserving the matched tool record's parsed source once the producer names it.
    func tool(in turns: [ChatTurn]) -> ChatItem? {
      guard let question = questions.first else { return nil }
      if let record, let item = turns.flatMap(\.items).first(where: { $0.id == record }) {
        var card = ChatItem(id: id, kind: .tool, text: item.text, title: question.header)
        card.source = item.source
        card.directory = item.directory
        return card
      }
      return ChatItem(id: id, kind: .tool, text: operation ?? "", title: question.header)
    }

    /// The first question's operation without the "<tool>\n" prefix an approval's text carries.
    var operation: String? {
      guard let question = questions.first else { return nil }
      let prefix = question.header + "\n"
      return question.text.hasPrefix(prefix) ? String(question.text.dropFirst(prefix.count)) : question.text
    }

    /// Convert chosen labels or typed text to wire answers, keyed by question ID throughout.
    func answers(_ chosen: [String: String]) -> [String: Answer] {
      // Question ids are unique in an interaction the app asked (Chat.interactions); the first answer wins otherwise.
      Dictionary(questions.map { question in
        let text = chosen[question.id] ?? "", labels = question.options.map(\.label)
        let parts = labels.contains(text) ? [text] : text.components(separatedBy: ", ")
        let indices = parts.compactMap { labels.firstIndex(of: $0) }
        return (question.id, !text.isEmpty && indices.count == parts.count ? .options(indices) : .text(text))
      }, uniquingKeysWith: { first, _ in first })
    }

    /// Approvals use the existing approval card: option 0 allows, option 1 denies, dismiss defers to Terminal.
    var permission: ChatSidePermission? {
      guard approval, questions.count == 1, let question = questions.first,
        question.options.count >= 2, !question.custom, !question.multiple
      else { return nil }
      let title = question.header.hasSuffix("?") ? question.header : "Allow \(question.header)?"
      // Operation text matches the old card; the producer's code block names its language.
      let language = question.blocks?.first(where: { $0.kind == "code" })?.language ?? "json"
      return .init(
        id: id, title: title, operation: question.text.isEmpty ? question.header : question.text,
        language: language)
    }

    /// The option of an approval that allows more of its kind until the agent's session ends ("allow edits in work/ … for
    /// this session"), by its words: never Allow or Deny.
    var sessionOption: Int? {
      guard approval, let options = questions.first?.options else { return nil }
      return options.indices.dropFirst(2).first { index in
        [options[index].id, options[index].label].contains { $0.range(of: "session", options: .caseInsensitive) != nil }
      }
    }

    /// The option of an approval that ends the agent's questions for good (`AlwaysApprove`), by its id: never Allow or Deny.
    var alwaysOption: Int? {
      guard approval, let options = questions.first?.options else { return nil }
      return options.indices.dropFirst(2).first { options[$0].id == AlwaysApprove.id }
    }

    /// The UI card an interaction turns into: a permission approval, an inline question form, or a standalone question.
    enum Card { case permission(PendingApproval), toolQuestions(PendingApproval), standalone(ChatSideQuestion) }

    /// Maps this interaction into its UI card (`PendingApproval` or `ChatSideQuestion`) according to `presentation`.
    @MainActor
    func card(turns: [ChatTurn], anchorTurnID: String? = nil, anchorItemID: String? = nil, session: String?,
              complete: @escaping (PendingApproval) -> Void) -> Card? {
      switch presentation {
      case .closed: return nil
      case .permission(let permission):
        return .permission(PendingApproval(key: key ?? id, interaction: id, operation: permission.operation,
                                           item: tool(in: turns), turnID: turn, toolItemID: record,
                                           anchorTurnID: anchorTurnID, anchorItemID: anchorItemID,
                                           sessionOption: sessionOption, sessionScope: sessionOption.map { questions[0].options[$0].label },
                                           alwaysOption: alwaysOption, complete: complete))
      case .toolQuestions:
        let form = ClaudeQuestions(questions.map { question in
          ClaudeQuestions.Question(text: question.text, header: question.header,
                                   options: question.options.map { .init(label: $0.label, description: $0.detail ?? "", preview: nil) },
                                   multiple: question.multiple, key: question.id)
        })
        return .toolQuestions(PendingApproval(key: id, interaction: id, operation: questions.map(\.text).joined(separator: "\n"),
                                              turnID: turn, toolItemID: record, anchorTurnID: anchorTurnID,
                                              anchorItemID: anchorItemID, questions: form, complete: complete))
      case .standalone:
        return session.flatMap { ChatSideQuestion(interaction: self, session: $0) }.map(Card.standalone)
      }
    }

    /// Translates a decided `PendingApproval` into its wire response; nil when dismissed/expired.
    @MainActor
    static func response(for approval: PendingApproval, chosenOption: Int? = nil) -> Response? {
      switch (approval.decision, approval.questionDraft) {
      case (.allow, _?): approval.structuredAnswers.map(Response.ordered) ?? .labels(approval.answers ?? [:])
      case (.deny, _?): .skip
      case (.allow, nil), (.deny, nil): .option(chosenOption ?? approval.chosenOption ?? (approval.decision == .allow ? 0 : 1))
      default: nil
      }
    }

    /// Translates a decided `PendingApproval` into wire answers (`[:]` on dismiss when `dismissAsEmpty` is true).
    @MainActor
    func answers(for approval: PendingApproval, chosenOption: Int? = nil, dismissAsEmpty: Bool = false) -> [String: HelperChat.Answer]? {
      guard let response = Self.response(for: approval, chosenOption: chosenOption) else { return dismissAsEmpty ? [:] : nil }
      return answerInput(response: response)
    }

    /// Wire answers and safety choice for a side-conversation permission decision (read-only side chats always deny).
    func sidePermissionAnswer(allow: Bool, readOnly: Bool) -> (choice: SafetyRecord.Choice, answers: [String: HelperChat.Answer])? {
      guard let question = questions.first else { return nil }
      let permitted = allow && !readOnly
      return (permitted ? .allow : .deny, [question.id: .options([permitted ? 0 : 1])])
    }
  }

  struct Menu: Sendable {
    let choices: [Choice]
    let current: String?
    var `default`: String? = nil
  }

  typealias Sent = Api.ChatSent

  /// chat.command result; captions are the app's (c1654cc ChatCommands shell/stop results).
  typealias Outcome = Api.ChatOutcome

  struct Delivery: LocalizedError {
    let errorDescription: String?
    let uncertain: Bool
    /// The helper's code for why, when it gave one ("deadline").
    var code: String? = nil
  }

  /// The helper's words for why a message waits or was not typed, their code apart ("terminal_draft: Claude's prompt…"):
  /// the apps act on the code and show the words.
  nonisolated static func refusal(_ text: String) -> HelperFailure {
    let parts = text.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false)
    guard parts.count == 2, !parts[0].isEmpty, parts[0].allSatisfy({ $0.isLowercase || $0 == "_" }) else { return .init(code: "other", message: text) }
    return .init(code: String(parts[0]), message: parts[1].trimmingCharacters(in: .whitespaces))
  }

  struct Transcript: Sendable {
    let key: String
    let path: String
    let session: String
    var earlier: String?
  }


  enum Event {
    case history(History)
    case records([Record])
    case page(Page)
    case replacement(Page)
    /// A watched transcript's read: the whole recent page when `snapshot.initial` (first read or a
    /// replaced file), else only the records appended since the previous read.
    case archive(Page)
    case state(State)
    case queue([Queued], HelperFailure?)
    case interaction(Interaction)
    case exit
  }

  // The Mac app's live chat client, on its helper's chat part.
  #if canImport(AppKit)
  private(set) var route: Route
  /// Set for an archived conversation read from its transcript without a live terminal.
  let transcript: Transcript?
  let endpoint: HelperWorkspace.Endpoint
  var receive: ((Event) -> Void)?
  var failed: ((any Error) -> Void)?
  /// Whether the host lists no agent for the terminal (`unlisted`) changed.
  var listingChanged: (() -> Void)?
  var unlisted: Bool { link?.unlisted == true }
  /// The chat on its helper's chat part (Dispatch/Helper/Chat.swift); nil while its host's route is not open.
  private let link: ChatLink?
  var operations: ChatOperations?
  private var closed = false

  init(
    terminal: UInt64, session: String? = nil, endpoint: HelperWorkspace.Endpoint = .local
  ) {
    route = Route(terminal: terminal, session: session)
    self.endpoint = endpoint
    transcript = nil
    link = ChatLink.route(endpoint).map { ChatLink(route: $0, pane: session == nil ? UInt16(exactly: terminal) : nil, chat: session.flatMap { UInt32($0) }) }
  }

  /// A transcript the harness reads directly: its archive selector (chat_key.transcript) unchanged.
  init(archive: Transcript, endpoint: HelperWorkspace.Endpoint = .local) {
    route = Route(terminal: 0, session: archive.session)
    self.endpoint = endpoint
    transcript = archive
    link = ChatLink.route(endpoint).map { ChatLink(route: $0, transcript: .init(key: archive.key, path: Array(archive.path.utf8), session: archive.session)) }
  }

  /// The chat part's commands for this chat (send, answer, the queue, ...); lost while its host is not connected.
  func linked() throws -> ChatLink {
    guard !closed, let link, ChatLink.route(endpoint) == link.route else { throw LinkError.lost }
    return link
  }

  /// `linked` for a message: without a connection it certainly was not sent.
  func delivering() throws -> ChatLink {
    do { return try linked() } catch LinkError.lost { throw ChatLink.unsent }
  }

  /// One history page before `earlier` (nil: the newest), live or archived.
  func page(earlier: String?) async throws -> Page { try await linked().page(earlier: earlier) }

  private func wiredLink() throws -> ChatLink {
    try Task.checkCancellation()
    let link = try linked()
    link.receive = { [weak self] event in self?.receive?(event) }
    link.failed = { [weak self] error in self?.failed?(error) }
    link.listingChanged = { [weak self] in self?.listingChanged?() }
    return link
  }

  func open(refresh: Bool = false) async throws { try await wiredLink().open(refresh: refresh) }

  /// `open(refresh: true)` after the open in flight (ChatLink.reopen).
  func reopen() async throws { try await wiredLink().reopen() }


  @discardableResult
  func close() -> [Task<Void, Never>] {
    closed = true
    var pending = operations?.cancel(owner: self) ?? []
    pending += link?.close() ?? []
    receive = nil
    failed = nil
    listingChanged = nil
    return pending
  }

  func side(question: String, readOnly: Bool) async throws -> HelperChat {
    HelperChat(terminal: route.terminal, session: String(try await linked().side(question: question, readOnly: readOnly)), endpoint: endpoint)
  }
  #endif
}

extension Api.ChatBackgroundShell {
  // Keep `started_ms` non-defaulted so calls omitting it resolve unambiguously to the generated `startedMs:` init.
  init(id: String, name: String? = nil, command: String? = nil, started_ms: UInt64?) {
    self.init(id: id, name: name, command: command, startedMs: started_ms)
  }
  var started_ms: UInt64? { startedMs }
}

extension Api.ChatSent {
  init(written: Bool, may_have_sent: Bool, reason: String?) {
    self.init(written: written, uncertain: may_have_sent, reason: reason)
  }
  var may_have_sent: Bool { uncertain }

  func confirmed() throws {
    guard written else {
      let refusal = reason.map(HelperChat.refusal)
      throw HelperChat.Delivery(
        errorDescription: refusal?.message ?? "The message was not sent. Your draft is preserved.",
        uncertain: uncertain, code: refusal?.code)
    }
  }
}

extension Api.ChatOutcome {
  init(kind: String, sent: HelperChat.Sent?, command: String?, output: String?, title: String?, text: String?) {
    switch kind {
    case "sent": self = .sent(sent ?? .init(written: true))
    case "shell": self = .shell(.init(command: command ?? "", output: output ?? ""))
    case "stopping": self = .stopping
    case "result": self = .result(.init(title: title ?? "", text: text ?? ""))
    default: self = .unknown(0, [])
    }
  }

  func confirmed() throws {
    if case .sent(let s) = self { try s.confirmed() }
  }

  func result(agent: String) -> ChatCommandResult? {
    switch self {
    case .shell(let s):
      return .init(title: "!" + s.command, text: s.output.isEmpty ? "Command completed with no output." : s.output)
    case .stopping:
      return .init(title: "Background terminals", text: "\(agent) is stopping all background terminals.")
    case .result(let r):
      return .init(title: r.title, text: r.text)
    default: return nil
    }
  }
}

#if canImport(AppKit)
extension HelperChat.Binding {
  var process: AgentProcess? {
    guard let pid, let start, start.count == 2, let executable else { return nil }
    return AgentProcess(
      executable: executable, pid: pid_t(clamping: pid), startedSeconds: start[0],
      startedMicroseconds: start[1])
  }
}
#endif
