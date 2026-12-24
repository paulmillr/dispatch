import Foundation
import Observation
import Term

/// Program status records (OSC 7501) by terminal surface, as each terminal last reported them.
/// Programs report these themselves; nothing here is scraped from the screen. A done or error
/// record shows until the user types in its terminal (the engine still keeps it).
///
/// An agent Chat follows reports itself here too: Codex 0.178 sends `state=working:app=codex`, then
/// `state=done:app=codex` when a turn ends. Chat already marks that turn unread until its output is seen, and nobody
/// types in a terminal whose tab shows Chat, so the agent's own done and error records are not shown (`agent`): the
/// tab stayed marked finished however often it was opened and read. Its working and blocked records still show (the
/// agent itself replaces them), and so do another program's records in that terminal.
@MainActor @Observable
final class ProgramStatusStore {
    private(set) var records: [UUID: [ProgramStatus]] = [:]
    /// Per surface, the newest done/error record the user has seen: older ones stop showing.
    private var seen: [UUID: UInt64] = [:]
    /// Terminals whose bell (BEL) rang while they were not shown, until the user types in them (or, for a terminal
    /// whose agent Chat follows, sees its newest output: `heard`).
    private(set) var rang: Set<UUID> = []
    /// The agent Chat follows in a terminal, as its records name it (`app`: "codex"); nil without one.
    @ObservationIgnored var agent: @MainActor (UUID) -> String? = { id in
        TerminalRuntime.shared.chat.sessions[id].flatMap { $0.active ? $0.agentID : nil }
    }

    func update(_ id: UUID, _ new: [ProgramStatus]) {
        records[id] = new.isEmpty ? nil : new
    }

    /// The records worth showing: working, blocked and idle ones, and unseen done and error ones.
    func visible(_ id: UUID) -> [ProgramStatus] {
        let seen = seen[id] ?? 0
        let all = records[id] ?? []
        guard all.contains(where: \.finished) else { return all }
        let agent = agent(id)?.lowercased()
        return all.filter { !$0.finished || ($0.serial > seen && (agent == nil || $0.app?.lowercased() != agent)) }
    }

    func visible(_ ids: [UUID]) -> [ProgramStatus] { ids.flatMap(visible) }

    /// A terminal not on screen rang its bell: its tab is marked until the user types in it.
    func ring(_ id: UUID) {
        if !rang.contains(id) { rang.insert(id) }
    }

    /// The user typed in the terminal: its done and error records have been seen, and its bell heard.
    func acknowledge(_ id: UUID) {
        if rang.contains(id) { rang.remove(id) }
        guard let newest = records[id]?.filter(\.finished).map(\.serial).max(), newest > seen[id] ?? 0 else { return }
        seen[id] = newest
    }

    /// The newest output of the agent Chat follows in the terminal is in sight: its bell is heard. Its tab shows Chat,
    /// where nobody types in the terminal, so a bell rung meanwhile stayed on the tab for good.
    func heard(_ id: UUID) {
        if rang.contains(id) { rang.remove(id) }
    }

    /// The terminal is gone (or replaced: a new engine numbers its reports from 1 again).
    func close(_ id: UUID) {
        records[id] = nil
        seen[id] = nil
        if rang.contains(id) { rang.remove(id) }
    }
}

extension ProgramStatus {
    var finished: Bool { state == .done || state == .error }

    /// What the record needs from the user, for the tab's hover card: "terraform · Awaiting approval: Apply 3 to add…".
    var summary: String {
        let name = Self.display(title) ?? app ?? "Program"
        var activity: String
        switch state {
        case .idle: activity = "Idle"
        case .working: activity = "Working"
        case .done: activity = "Done"
        case .error: activity = "Failed"
        case .blocked:
            activity = switch kind {
            case .permission: "Awaiting approval"
            case .question: "Question for you"
            case .auth: "Needs authentication"
            case nil: "Blocked"
            }
        }
        if let progress { activity += " \(progress)%" }
        guard let message = Self.display(message) else { return name + " · " + activity }
        let short = message.count > 120 ? String(message.prefix(119)) + "…" : message
        return name + " · " + activity + ": " + short
    }

    /// Program text as shown outside the grid: format characters (bidirectional overrides and
    /// isolates, zero-width joiners and spaces) removed, runs of whitespace collapsed; nil when empty.
    static func display(_ text: String?) -> String? {
        guard let text else { return nil }
        let kept = String(String.UnicodeScalarView(text.unicodeScalars.filter { $0.properties.generalCategory != .format }))
        let compact = kept.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        return compact.isEmpty ? nil : compact
    }
}
