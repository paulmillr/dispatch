import DispatchCore
import Foundation
#if canImport(AppKit)
import AppKit
import Observation
import Term
@preconcurrency import UserNotifications
#endif

enum PaneUrgency: Int, CaseIterable {
    case waiting, unread, running, idle

    /// The precedence the Mac and the iPhone share: needs you, then working, then an unseen result.
    init(waiting: Bool, working: Bool, unread: Bool) {
        self = waiting ? .waiting : working ? .running : unread ? .unread : .idle
    }

    #if canImport(AppKit)
    /// `programs`: the surface's visible OSC 7501 records; `bell`: its bell rang while it was not shown.
    @MainActor init(session: ChatSession?, programs: [ProgramStatus] = [], bell: Bool = false) {
        let waiting = session?.approvals.contains(where: \.pending) == true || session?.agentAttention != nil
            || programs.contains { $0.state == .blocked }
        let working = session?.active == true && session?.busy == true || programs.contains { $0.state == .working }
        let unread = session?.hasNewMessages == true || programs.contains(where: \.finished) || bell
        self.init(waiting: waiting, working: working, unread: unread)
    }
    #endif
}

#if canImport(AppKit)

struct AttentionEntry: Identifiable {
    let id: UUID
    /// The tab as the sidebar names it: its conversation's title, else its agent's or its own name.
    let title: String
    /// Where it is: its space, and the host when it is not this Mac ("release on mini"). Never a tmux window's name,
    /// which tmux takes from the program running (`dispatch-helper` for an agent Dispatch launched) and the title
    /// already names.
    let place: String
    let urgency: PaneUrgency
    /// Its space is muted.
    var muted = false
    /// Nothing tells of it: a muted space's finished turn, program or bell. What waits for the user is never silent, or
    /// the agent would wait with no word of it (the phone's `AgentAlerts.silenced`).
    var silent: Bool { muted && urgency != .waiting }

    @MainActor
    static func entries(workspace: Workspace, sessions: [UUID: ChatSession], programs: ProgramStatusStore? = nil, automaticNames: Bool = false) -> [Self] {
        var result: [Self] = []
        for space in workspace.presentationSpaces {
            for tab in space.tabs {
                for surface in tab.surfaceIDs {
                    let session = sessions[surface]
                    let urgency = PaneUrgency(session: session, programs: programs?.visible(surface) ?? [],
                                              bell: programs?.rang.contains(surface) == true)
                    let host = workspace.hosts.record(workspace.hosts.terminals[surface]?.host ?? space.hostID)
                    // Only panes that want attention are shown or announced, so only theirs follow title changes.
                    let shown = urgency == .idle ? tab : workspace.liveTab(tab.id) ?? tab
                    let conversation = session?.active == true ? session?.conversationTitle : nil
                    let agent = TerminalRuntime.agent(of: shown, session: session)
                    // As the sidebar names the tab: a multiplexer's window by its own rules (a name the user chose, the
                    // conversation, the launcher's as the agent's), else the pane.
                    let window = space.containers.first { $0.terminals.contains { $0.id == tab.id } }
                    let label = window?.displayLabel(automatic: automaticNames, conversation: conversation, agent: agent)
                        ?? shown.displayLabel(automatic: automaticNames, conversation: conversation, agent: agent)
                    let title = TerminalTab.shown(label, agent: agent)
                    let name = urgency == .idle ? space.name : workspace.liveName(space)
                    let place = host.id == .local ? name : "\(name) on \(host.name)"
                    result.append(Self(id: surface, title: title, place: place, urgency: urgency, muted: space.muted))
                }
            }
        }
        // Preserve workspace order within a group; background activity must not
        // arbitrarily reshuffle equally urgent panes.
        return result.enumerated().sorted {
            $0.element.urgency == $1.element.urgency ? $0.offset < $1.offset : $0.element.urgency.rawValue < $1.element.urgency.rawValue
        }.map(\.element)
    }
}

/// Attention follows reported session state. Marking a response read never answers or
/// dismisses a live approval, and repeated observations never repeat an alert.
@MainActor @Observable
final class AttentionCoordinator: NSObject, UNUserNotificationCenterDelegate {
    @ObservationIgnored private weak var controller: AppDelegate?
    @ObservationIgnored private var previous: [UUID: String] = [:]
    @ObservationIgnored private var announced: [UUID: [PaneUrgency: String]] = [:]
    @ObservationIgnored private var notificationsEnabled = false
    @ObservationIgnored private var started = false
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var notificationTasks: [UUID: Task<Void, Never>] = [:]
    /// The Dock badge this coordinator last set (`.none`: not yet), so an unchanged pass leaves AppKit alone.
    @ObservationIgnored private var badge: String?? = .none
    /// Delivered alerts were cleared since notifications were last turned off; clearing again would only cost an XPC.
    @ObservationIgnored private var deliveredCleared = false
    /// What the passes did, for tests: a burst of session changes is one pass, an unchanged pass touches no system API.
    struct Effects: Equatable { var passes = 0, badges = 0, removals = 0 }
    @ObservationIgnored private(set) var effects = Effects()
    var notificationError: String?
    /// macOS refuses Dispatch's banners (System Settings › Notifications): Settings says so in the card, with a link there.
    var notificationsDenied = false

    init(controller: AppDelegate) { self.controller = controller }

    /// Dispatch's page in System Settings › Notifications.
    static var systemSettingsURL: URL? {
        URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
            + (Bundle.main.bundleIdentifier.map { "?id=" + $0 } ?? ""))
    }

    /// Reads whether macOS allows banners now, without asking: after a visit to System Settings the card follows.
    func refreshAuthorization() {
        Task { [weak self] in
            let status = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
            self?.notificationsDenied = status == .denied
            if status == .authorized { self?.notificationError = nil }
        }
    }

    var entries: [AttentionEntry] { rows.filter { !$0.silent } }
    /// `entries` and the silent ones, which `transitions` takes note of.
    var rows: [AttentionEntry] {
        guard let controller else { return [] }
        return AttentionEntry.entries(workspace: controller.workspace, sessions: TerminalRuntime.shared.chat.sessions,
                                       programs: TerminalRuntime.shared.programs, automaticNames: controller.settings.values.automaticTabNames)
            .filter { $0.urgency == .waiting || $0.urgency == .unread }
    }
    var waitingCount: Int { entries.filter { $0.urgency == .waiting }.count }
    var unreadCount: Int { entries.filter { $0.urgency == .unread }.count }
    var readyResponses: [AttentionEntry] {
        entries.filter { $0.urgency == .unread && eventKey($0) != nil }
    }
    /// ⌘J and ⇧⌘J have somewhere to go (`navigate`): an approval or question waiting, or a reply ready.
    var navigable: Bool { entries.contains { $0.urgency == .waiting || ($0.urgency == .unread && eventKey($0) != nil) } }
    /// The first agent waiting outside the active terminal, unless its banner was dismissed for this very wait.
    var banner: AttentionEntry? {
        entries.first { $0.urgency == .waiting && $0.id != controller?.workspace.activeSurfaceID && dismissed[$0.id] != waitKey($0.id) }
    }

    /// Waits whose banner the user dismissed (its ×), by terminal: what each waited on (`waitKey`). A new wait of the same
    /// terminal shows again; the terminal's own marks (sidebar, ⌘J) are unaffected.
    private(set) var dismissed: [UUID: String] = [:]

    /// What a waiting terminal waits on: its pending approval, else the agent's own words (`ChatSession.agentAttention`,
    /// e.g. a failed turn's error), else the program's blocked report.
    func waitKey(_ id: UUID) -> String {
        let session = TerminalRuntime.shared.chat.sessions[id]
        if let approval = session?.approvals.first(where: \.pending) { return "approval-" + approval.id.uuidString }
        if let attention = session?.agentAttention { return "attention-" + attention }
        let blocked = TerminalRuntime.shared.programs.visible(id).first { $0.state == .blocked }
        return "program-" + (blocked.map { $0.id + ":" + ($0.message ?? "") } ?? "")
    }

    /// The banner's ×: hides it for what this terminal waits on now.
    func dismissBanner(_ id: UUID) {
        dismissed[id] = waitKey(id)
    }

    /// With previews hidden (System Settings › Notifications › Show previews), a banner shows only the placeholder: no
    /// pane name, folder or agent text, on the lock screen or in screen shares.
    static let category = UNNotificationCategory(identifier: "pane-attention", actions: [
        UNNotificationAction(identifier: "show-pane", title: "Show", options: [.foreground])
    ], intentIdentifiers: [], hiddenPreviewsBodyPlaceholder: "An agent needs you", options: [.customDismissAction])

    func start() {
        guard !started else { return }
        started = true
        generation += 1
        badge = .none; deliveredCleared = false
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.setNotificationCategories([Self.category])
        observe()
    }

    func stop() {
        started = false
        notificationsEnabled = false
        generation += 1
        notificationTasks.values.forEach { $0.cancel() }
        notificationTasks.removeAll()
        setBadge(nil)
    }

    private func setBadge(_ label: String?) {
        guard badge != .some(label) else { return }
        badge = .some(label)
        effects.badges += 1
        NSApp.dockTile.badgeLabel = label
    }

    private func observe() {
        guard started else { return }
        let generation = generation
        effects.passes += 1
        withObservationTracking {
            guard let controller else { return }
            let preferences = controller.settings.values
            // One evaluation per pass: the badge and the alerts both come from these rows.
            let rows = self.rows
            let events = transitions(rows)
            let waiting = rows.count(where: { $0.urgency == .waiting })
            setBadge(preferences.attentionDockBadge && waiting > 0 ? String(waiting) : nil)
            if preferences.attentionNotifications && !notificationsEnabled {
                Task { [weak self] in
                    do {
                        let allowed = try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert])
                        self?.notificationsDenied = !allowed; self?.notificationError = nil
                    } catch let error as UNError where error.code == .notificationsNotAllowed {
                        // macOS's own words ("Notifications are not allowed for this application") say less than the card.
                        self?.notificationsDenied = true; self?.notificationError = nil
                    } catch { self?.notificationError = error.localizedDescription }
                }
            }
            notificationsEnabled = preferences.attentionNotifications
            // Off, nothing new is delivered (a request finishing late removes itself), so clearing once is enough.
            if notificationsEnabled { deliveredCleared = false } else if !deliveredCleared {
                deliveredCleared = true
                effects.removals += 1
                UNUserNotificationCenter.current().removeAllDeliveredNotifications()
            }
            for entry in events where !(NSApp.isActive && controller.workspace.isSurfacePresented(entry.id)) {
                // Nautical's bell marks a finished reply in place of the attention sound.
                if preferences.shipsBell && entry.urgency == .unread && SidebarThemeStore.shared.current == .nautical {
                    ShipsBell.strike()
                } else if preferences.attentionSound { NSSound(named: "Glass")?.play() }
                if preferences.attentionNotifications { notify(entry) }
            }
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, self.generation == generation else { return }
                self.observe()
            }
        }
    }

    /// Unread output includes progress and tool updates; only an ended response
    /// can produce a completion alert. Unknown or disconnected activity cannot.
    private func eventKey(_ row: AttentionEntry) -> String? {
        guard let session = TerminalRuntime.shared.chat.sessions[row.id] else { return nil }
        if row.urgency == .waiting {
            return session.approvals.first(where: \.pending).map { "waiting-" + $0.id.uuidString }
        }
        guard row.urgency == .unread, session.active, !session.busy, !session.inputBlocked,
              !session.loadingHistory,
              !session.awaitingPromptAck, session.submissionID == nil, session.interruptionID == nil,
              let turn = session.turns.last, turn.ended != nil,
              session.activeTurnID == nil || session.activeTurnID == turn.id,
              let response = turn.items.last(where: { $0.kind != .notice }),
              response.kind == .assistant, !response.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return "response-" + (session.sessionID ?? "") + ":" + turn.id
    }

    /// Keep the last alert per kind across temporary activity changes, so the
    /// same response or approval does not alert again when its row reappears. A silent row counts as told, so
    /// unmuting its space does not alert for what finished meanwhile.
    func transitions(_ rows: [AttentionEntry]) -> [AttentionEntry] {
        var current: [UUID: String] = [:]
        var fresh: [AttentionEntry] = []
        for row in rows {
            guard let key = eventKey(row) else { continue }
            guard !row.silent else { announced[row.id, default: [:]][row.urgency] = key; continue }
            current[row.id] = key
            if announced[row.id]?[row.urgency] != key {
                fresh.append(row)
                announced[row.id, default: [:]][row.urgency] = key
            }
        }
        let retired = previous.keys.filter { previous[$0] != current[$0] }
        for id in retired { notificationTasks[id]?.cancel() }
        if started, !retired.isEmpty {
            let identifiers = retired.map { "attention-\($0)" }
            effects.removals += 1
            UNUserNotificationCenter.current().removePendingNotificationRequests(withIdentifiers: identifiers)
            UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: identifiers)
        }
        previous = current
        let surfaces = Set(controller?.workspace.allSurfaceIDs ?? [])
        announced = announced.filter { surfaces.contains($0.key) }
        notificationTasks = notificationTasks.filter { surfaces.contains($0.key) }
        return fresh
    }

    func navigate(_ delta: Int) {
        let rows = entries.filter { $0.urgency == .waiting } + readyResponses
        guard !rows.isEmpty else { return }
        let index = rows.firstIndex { $0.id == controller?.workspace.activeSurfaceID }
        let next: Int = index.map { (index: Int) -> Int in
            (index + delta % rows.count + rows.count) % rows.count
        } ?? (delta < 0 ? rows.count - 1 : 0)
        let entry = rows[next]
        if entry.urgency == .unread, let request = notificationRequest(for: entry) {
            openNotification(request.content.userInfo)
        } else { focus(entry.id) }
    }

    func focus(_ id: UUID) {
        guard let controller, controller.workspace.allSurfaceIDs.contains(id) else { return }
        controller.workspace.selectSurface(id)
        controller.window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        DispatchQueue.main.async { TerminalRuntime.shared.focusActive() }
    }

    /// Native banners choose their own wrapping; keep the excerpt short enough
    /// for roughly two lines, without changing or summarizing the agent's words.
    static func preview(_ text: String) -> String {
        let blocks = ChatMarkdownBlock.parse(TextRendering.visible(TextRendering.prefix(text, scalars: 8_192).text))
        let plain = blocks.compactMap { block -> String? in
            let source: String
            switch block.kind {
            case .rule: return nil
            case .code: return block.text
            case .table(let rows): source = rows.map { $0.joined(separator: " · ") }.joined(separator: " ")
            default: source = block.text
            }
            return ChatInlineMath.plain(source)
        }.joined(separator: " ")
        let compact = plain.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        let bounded = TextRendering.prefix(compact, scalars: 159)
        guard bounded.truncated else { return bounded.text }
        // Whole characters only: a bound inside one (an emoji's joiner or skin tone) leaves it out rather than half.
        var text = Substring(bounded.text)
        if let last = text.last, last != compact[compact.index(compact.startIndex, offsetBy: text.count - 1)] {
            text = text.dropLast()
        }
        return String(text) + "…"
    }

    func notificationRequest(for entry: AttentionEntry) -> UNNotificationRequest? {
        guard let key = eventKey(entry), let session = TerminalRuntime.shared.chat.sessions[entry.id] else { return nil }
        // The title is the tab, whole; the subtitle what happened, then where ("Done · release on mini"); the body
        // the reply, the operation asked for or the question.
        let content = UNMutableNotificationContent()
        let rowID: String, event: String
        if let approval = session.approvals.first(where: \.pending), entry.urgency == .waiting {
            event = approval.questions == nil ? "Permission needed" : "Question for you"
            content.body = Self.preview(approval.questions?.questions.map(\.text).joined(separator: " ") ?? approval.operation)
            rowID = "approval-\(approval.id)"
        } else {
            guard let turn = session.turns.last,
                  let response = turn.items.last(where: { $0.kind == .assistant }) else { return nil }
            event = "Done"
            content.body = Self.preview(response.text)
            rowID = response.rowID ?? "\(turn.id.utf8.count):\(turn.id):\(response.id)"
        }
        content.title = entry.title
        content.subtitle = event + " · " + entry.place
        content.categoryIdentifier = "pane-attention"
        content.threadIdentifier = "pane-\(entry.id)"
        content.userInfo = ["surface": entry.id.uuidString, "conversation": session.sessionID ?? "", "row": rowID, "event": key]
        return UNNotificationRequest(identifier: "attention-\(entry.id)", content: content, trigger: nil)
    }

    private func isCurrentNotification(_ info: [AnyHashable: Any]) -> Bool {
        guard let raw = info["surface"] as? String, let id = UUID(uuidString: raw),
              let key = info["event"] as? String, let entry = entries.first(where: { $0.id == id }) else { return false }
        return eventKey(entry) == key
    }

    func openNotification(_ info: [AnyHashable: Any]) {
        guard let raw = info["surface"] as? String, let id = UUID(uuidString: raw),
              controller?.workspace.allSurfaceIDs.contains(id) == true else { return }
        let current = isCurrentNotification(info)
        focus(id)
        guard let session = TerminalRuntime.shared.chat.sessions[id],
              info["conversation"] as? String == (session.sessionID ?? ""),
              let rowID = info["row"] as? String,
              session.visibleTranscriptRows.contains(where: { $0.id == rowID }) else { return }
        session.followRevision = nil
        session.atBottom = false
        session.scrollAnchor = rowID
        TerminalRuntime.shared.chat.showChat(session)
        session.scrollPosition.restore(.init(id: rowID, offset: 0))
        if current { session.hasNewMessages = false }
    }

    private func notify(_ entry: AttentionEntry) {
        guard let key = eventKey(entry) else { return }
        let generation = generation
        // Serialize replacements for a pane. If work resumes while add() is
        // pending, retire that alert before a newer request can replace it.
        let predecessor = notificationTasks[entry.id]
        notificationTasks[entry.id] = Task { [weak self] in
            await predecessor?.value
            do {
                try Task.checkCancellation()
                let center = UNUserNotificationCenter.current()
                let allowed = try await center.requestAuthorization(options: [.alert])
                try Task.checkCancellation()
                guard let self, allowed, self.notificationsEnabled, self.generation == generation,
                      let current = self.entries.first(where: { $0.id == entry.id }),
                      self.eventKey(current) == key, let request = self.notificationRequest(for: current) else { return }
                if NSApp.isActive, self.controller?.workspace.isSurfacePresented(entry.id) == true { return }
                try await center.add(request)
                if Task.isCancelled || !self.notificationsEnabled || !self.isCurrentNotification(request.content.userInfo) {
                    center.removeDeliveredNotifications(withIdentifiers: [request.identifier])
                }
            } catch is CancellationError { }
            catch { self?.notificationError = error.localizedDescription }
        }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                           withCompletionHandler completionHandler: @escaping () -> Void) {
        if response.actionIdentifier != UNNotificationDismissActionIdentifier {
            let info = Self.notificationInfo(response.notification.request.content)
            Task { @MainActor [weak self] in self?.openNotification(info) }
        }
        completionHandler()
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter,
                                           willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        let info = Self.notificationInfo(notification.request.content)
        return await MainActor.run { [weak self] in
            guard let self, self.notificationsEnabled, self.isCurrentNotification(info) else { return [] }
            if let raw = info["surface"] as? String, let id = UUID(uuidString: raw),
               NSApp.isActive, self.controller?.workspace.isSurfacePresented(id) == true { return [] }
            return [.banner, .list]
        }
    }

    private nonisolated static func notificationInfo(_ content: UNNotificationContent) -> [String: String] {
        ["surface", "conversation", "row", "event"].reduce(into: [:]) { result, key in
            result[key] = content.userInfo[key] as? String
        }
    }
}

extension TerminalRuntime {
    /// Whether any of these terminals has a result, a program's report or a bell nobody has seen: the unread mark.
    func unread(_ surfaces: [UUID]) -> Bool { AgentActivity(tabIDs: surfaces).finished }

    /// Mark as Read: what the unread mark stands for counts as seen, without opening it. Approvals and questions stay.
    func markRead(_ surfaces: [UUID]) {
        for id in surfaces {
            if let session = chat.sessions[id], session.hasNewMessages || session.finishedUnseen {
                session.hasNewMessages = false
                session.finishedUnseen = false
            }
            programs.acknowledge(id)
        }
    }
}

/// Nautical's ship's bell: two strikes of `ShipsBellSound`.
@MainActor enum ShipsBell {
    private static let sound: NSSound? = NSSound(data: ShipsBellSound.wav())

    static func strike() {
        guard let sound else { return }
        sound.stop()
        sound.play()
    }
}
#endif

/// The ship's bell's sound: two strikes, synthesized as a short WAV (a struck bell's inharmonic partials, each decaying
/// at its own rate), so nothing ships as a sound file. The Mac strikes it for Nautical (`ShipsBell`); the iPhone writes
/// it to `Library/Sounds` as its notifications' Ship's bell.
enum ShipsBellSound {
    static func wav(rate: Int = 44_100) -> Data {
        let fundamental = 880.0
        // Ratio to the fundamental, level, decay time in seconds.
        let partials: [(Double, Double, Double)] = [(0.5, 0.35, 1.8), (1, 1, 1.4), (2.0, 0.45, 0.9), (2.76, 0.3, 0.6),
                                                    (5.4, 0.15, 0.35), (8.93, 0.07, 0.2)]
        let strikes = [0.0, 0.42], length = 2.4
        let count = Int(length * Double(rate))
        var samples = [Double](repeating: 0, count: count)
        for strike in strikes {
            let start = Int(strike * Double(rate))
            for index in start..<count {
                let t = Double(index - start) / Double(rate)
                let attack = min(1, t / 0.002)
                var value = 0.0
                for (ratio, level, decay) in partials {
                    value += level * exp(-t / decay) * sin(2 * .pi * fundamental * ratio * t)
                }
                samples[index] += attack * value
            }
        }
        let peak = samples.map(abs).max() ?? 1
        var data = Data()
        func append<T: FixedWidthInteger>(_ value: T) { withUnsafeBytes(of: value.littleEndian) { data.append(contentsOf: $0) } }
        data.append(contentsOf: Array("RIFF".utf8)); append(UInt32(36 + count * 2))
        data.append(contentsOf: Array("WAVEfmt ".utf8)); append(UInt32(16)); append(UInt16(1)); append(UInt16(1))
        append(UInt32(rate)); append(UInt32(rate * 2)); append(UInt16(2)); append(UInt16(16))
        data.append(contentsOf: Array("data".utf8)); append(UInt32(count * 2))
        for sample in samples { append(Int16((max(-1, min(1, sample / peak * 0.45)) * 32_000).rounded())) }
        return data
    }
}
