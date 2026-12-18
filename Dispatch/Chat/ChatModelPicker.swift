import DispatchCore
import DispatchLink
import Foundation
import Observation

@MainActor @Observable
final class ChatModelPicker: Identifiable {
    let id: UUID
    enum Column { case model, effort }
    var column: Column
    var models: [AgentModelMenu.Choice] = []
    var efforts: [AgentModelMenu.Choice] = []
    var selectedModel: String
    var highlightedModel: String
    var highlightedEffort = ""
    /// Narrows a long model list (`showsModelSearch`). Typing is about models, so it brings the model column back.
    var modelQuery = "" {
        didSet {
            guard modelQuery != oldValue else { return }
            column = .model
            if !shownModels.contains(where: { $0.name == highlightedModel }), let first = shownModels.first { highlightedModel = first.name }
        }
    }
    var loading = false
    var error: String?
    var presented = true
    var scope: [AgentModelMenu.Choice] = []
    var highlightedScope = ""
    var scopeTitle = "Apply reasoning change"
    var scopeDetail: String?
    private var currentModel: String
    private var currentEffort: String?
    @ObservationIgnored private let confirmed: (String, String?) -> Void
    @ObservationIgnored private let finished: (Bool) -> Void
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var closing = false
    @ObservationIgnored private let cache: ChatModelChoicesCache
    @ObservationIgnored private let currentModelID: String
    @ObservationIgnored private var helper: HelperChat?
    /// How the picker reaches the agent through the helper; tests hand in their own.
    struct HelperOperations {
        let catalog: () async throws -> HelperChat.Menu
        let efforts: (String) async throws -> HelperChat.Menu
        let select: (String, String?) async throws -> (model: String, effort: String?)
        var command: (String) async throws -> Void = { _ in }
    }
    @ObservationIgnored private let transport: HelperOperations
    @ObservationIgnored private var interaction: HelperChat.Interaction?
    @ObservationIgnored private var answerTask: Task<Void, Never>?

    // The tracks, when the agent's models are a ladder (ChatModelLadder). A family name or level stands for a stop.
    enum TrackRow { case model, effort, security }
    struct TrackChoice: Equatable {
        var rung: String
        var effort: String?
    }
    struct TrackHeld: Equatable {
        let row: TrackRow
        /// Where the thumb is, in stops (1.5: halfway from the second stop to the third).
        var place: Double
    }
    /// Settings › General › Experiments & troubleshooting › Model sliders, as the helper's pickers read it. Off: always the lists.
    static var tracksEnabled = false
    @ObservationIgnored private var tracksAllowed = false
    /// Nil shows the lists. Before the catalog is known, one stop for a current model of a known family.
    private(set) var ladder: ChatModelLadder?
    private(set) var ladderKnown = false
    private(set) var trackConfirmed: TrackChoice?
    /// Where the thumbs are while a change waits or is on its way.
    private(set) var trackTarget: TrackChoice?
    private(set) var trackEfforts: [String: [AgentModelMenu.Choice]] = [:]
    private(set) var trackSending = false
    private(set) var trackFailedRow: TrackRow?
    private(set) var trackReturnRung: String?
    /// The level a waiting change brings the effort down from, and the one a confirmed change did.
    private var trackBroughtFrom: String?
    private var trackSettledFrom: String?
    private(set) var trackAnnouncement: String?
    private(set) var trackHeld: TrackHeld?
    /// The security command on its way, and the one that reached the agent, until the next change.
    private(set) var securityCommandRunning: String?
    private(set) var securityCommandSent: String?
    var trackRow: TrackRow
    /// The focus ring: the popover was opened or last moved by the keyboard.
    var keyboardFocus = false
    /// Whether the agent's change applies to this chat alone, as Claude's `s` does.
    @ObservationIgnored private var trackChatOnly = false
    @ObservationIgnored private var trackInFlight: TrackChoice?
    /// The level asked for, which a model without it brings down without forgetting it while the keys still move.
    @ObservationIgnored private var trackWantedEffort: String?
    @ObservationIgnored private var trackAnswered = false
    /// The row the latest change was made on, which says so if it fails.
    @ObservationIgnored private var trackChangedRow = TrackRow.model
    @ObservationIgnored private var rememberRung: (String) -> Void = { _ in }

    init(id: UUID = System.uuid(), model: String, effort: String?, column: Column,
         cache: ChatModelChoicesCache = ChatModelChoicesCache(), transport: HelperOperations,
         tracks: Bool = true, lastRung: String? = nil, chatOnly: Bool = false,
         rememberRung: @escaping (String) -> Void = { _ in },
         confirmed: @escaping (String, String?) -> Void, finished: @escaping (Bool) -> Void) {
        self.id = id
        currentModelID = model
        self.cache = cache
        self.transport = transport
        currentModel = model; currentEffort = effort; selectedModel = model; highlightedModel = model
        self.column = column; self.confirmed = confirmed; self.finished = finished
        trackRow = column == .model ? .model : .effort
        trackReturnRung = lastRung
        trackChatOnly = chatOnly
        tracksAllowed = tracks
        self.rememberRung = rememberRung
    }

    convenience init(model: String, effort: String?, column: Column, cache: ChatModelChoicesCache, helper: HelperChat,
                     lastRung: String? = nil, chatOnly: Bool = false, rememberRung: @escaping (String) -> Void = { _ in },
                     confirmed: @escaping (String, String?) -> Void, finished: @escaping (Bool) -> Void) {
        self.init(model: model, effort: effort, column: column, cache: cache, transport: HelperOperations(
            catalog: { try await helper.linked().modelMenu(route: helper.route) },
            efforts: { model in try await helper.linked().modelMenu(route: helper.route, model: model) },
            select: { model, effort in
                try await HelperChat.ModelTransport.select(route: helper.route, model: model, effort: effort, set: { input in
                    try await helper.linked().choose(model: input.model ?? model, effort: input.effort, session: input.session)
                }, read: { input in
                    .init(state: try await helper.linked().refresh(session: input.session).state)
                })
            }, command: { text in
                try await helper.linked().command(text, session: helper.route.session).confirmed()
            }), tracks: Self.tracksEnabled, lastRung: lastRung, chatOnly: chatOnly, rememberRung: rememberRung, confirmed: confirmed, finished: finished)
        self.helper = helper
    }

    func start(cycle: Bool = false) {
        if !cycle { showProvisionalTracks() }
        guard let name = cache.menuName(for: currentModel) ?? cachedClaudeRow(for: currentModel) else {
            loadHelper(cycle: cycle)
            return
        }
        currentModel = name; selectedModel = name; highlightedModel = name
        if !cycle, let catalog = cache.catalog {
            models = marked(catalog.models) { $0.name == currentModel }
            highlightedModel = models.first(where: { $0.name == currentModel })?.name ?? models.first?.name ?? ""
            if adoptLadder() {
                if let rung = ladder?.rung(reported: currentModel), !seedLevels(rung) {
                    run { try await self.readCurrentLevels() }
                }
                return
            }
            if let choices = cache.efforts(for: currentModel) { showEfforts(choices, for: currentModel) }
            else if column == .effort { showColumn(.effort) }
            return
        }
        loadHelper(cycle: cycle)
    }

    /// Claude reports a model ID (claude-sonnet-5-5); its rows name the model ("Sonnet 5.5", 2.1.302) or describe it
    /// ("Opus" · "Opus 5.5 · …"). Without this a model set outside the picker (Terminal's /model, a fresh session's
    /// banner) had no cached row, and every open walked Claude's whole model menu again.
    private func cachedClaudeRow(for model: String) -> String? {
        guard let rows = cache.catalog?.models, let row = AgentModelMenu.row(for: model, in: rows) else { return nil }
        cache.rememberAlias(model, menuName: row.name)
        return row.name
    }

    private func loadHelper(cycle: Bool) {
        run {
            let menu = try await self.transport.catalog()
            self.models = HelperChat.ModelTransport.choices(menu, detail: .description)
            self.cache.store(models: self.models, quickModels: [])
            if let current = menu.current { self.cache.rememberAlias(self.currentModel, menuName: current) }
            self.currentModel = menu.current ?? self.currentModel
            self.selectedModel = self.currentModel
            self.highlightedModel = self.models.first(where: \.current)?.name ?? self.models.first?.name ?? ""
            if !cycle, self.adoptLadder() {
                try await self.readCurrentLevels()
                return
            }
            if self.column == .effort || cycle {
                try await self.loadHelperEfforts(self.currentModel)
                if cycle, !self.efforts.isEmpty {
                    let index = self.efforts.firstIndex(where: \.current) ?? -1
                    let next = self.efforts[(index + 1) % self.efforts.count]
                    try await self.selectHelper(self.currentModel, effort: next.name)
                }
            }
        }
    }

    private func loadHelperEfforts(_ model: String) async throws {
        let menu = try await transport.efforts(model)
        selectedModel = model
        highlightedModel = model
        efforts = HelperChat.ModelTransport.choices(menu, detail: .description)
        cache.store(efforts: efforts, for: model)
        highlightedEffort = efforts.first(where: \.current)?.name ?? efforts.first?.name ?? ""
        if efforts.isEmpty { try await selectHelper(model, effort: nil) }
    }

    private func selectHelper(_ model: String, effort: String?) async throws {
        let observed = try await transport.select(model, effort)
        if observed.model != currentModelID || model == currentModel {
            cache.rememberAlias(observed.model, menuName: model)
        }
        currentModel = observed.model
        currentEffort = observed.effort
        confirmed(observed.model, observed.effort)
        presented = false
        finished(false)
    }

    func ask(_ value: HelperChat.Interaction) -> Bool {
        // Closed with its change on the way: the agent's question is the chat's to show, and a No to it is no failure.
        if closing, trackSending { trackAnswered = true; return false }
        guard presented, task != nil, value.questions.count == 1,
              let question = value.questions.first, !question.multiple, !question.custom else { return false }
        interaction = value
        scopeTitle = question.header
        scopeDetail = question.text
        scope = HelperChat.ModelTransport.choices(.init(choices: question.options, current: nil), detail: .description)
        highlightedScope = scope.first?.name ?? ""
        loading = false
        return true
    }

    func clearAsk(_ id: String) {
        guard interaction?.id == id else { return }
        interaction = nil
        scope = []
    }

    private func answerHelper(_ choice: AgentModelMenu.Choice) {
        guard let helper, let interaction, let question = interaction.questions.first,
              let index = question.options.firstIndex(where: { $0.id == choice.name }), answerTask == nil else { return }
        answerTask = Task {
            defer { answerTask = nil }
            do {
                let sent = try await helper.linked().answer(interaction.id, answers: [question.id: .options([index])], session: helper.route.session)
                try sent.confirmed()
                try Task.checkCancellation()
                clearAsk(interaction.id)
                trackAnswered = true
                loading = true
            } catch is CancellationError {
            } catch LinkError.lost { // the connection ended: its owner reports that and reconnects
            } catch { self.error = error.localizedDescription }
        }
    }

    /// Rows name the model as the footer does (opus 5.5, sol 6.1): Claude's rows name aliases ("Opus"), so theirs
    /// comes from the detail ("Opus 5.5 · …"); other rows name the model ID.
    func displayName(_ choice: AgentModelMenu.Choice) -> String {
        ChatModelControls.label(for: AgentModelMenu.claudeModelID(choice.detail) ?? choice.name)
    }

    func selectModel(_ name: String) {
        guard !loading, presented, models.contains(where: { $0.name == name }) else { return }
        if let choices = cache.efforts(for: name) {
            showEfforts(choices, for: name); column = .effort
            return
        }
        run { try await self.loadHelperEfforts(name); self.column = .effort }
    }

    func showColumn(_ column: Column) {
        self.column = column
        trackRow = column == .model ? .model : .effort
        if ladder != nil { return }
        if column == .effort, efforts.isEmpty, models.contains(where: { $0.name == selectedModel }) {
            selectModel(selectedModel)
        }
    }

    func selectEffort(_ choice: AgentModelMenu.Choice) {
        run {
            try await self.selectHelper(self.selectedModel, effort: choice.name)
        }
    }

    func selectScope(_ choice: AgentModelMenu.Choice) {
        answerHelper(choice)
    }

    func move(_ delta: Int) {
        let rows = !scope.isEmpty ? scope : column == .model ? shownModels : efforts
        guard !loading, !rows.isEmpty else { return }
        let name = !scope.isEmpty ? highlightedScope : column == .model ? highlightedModel : highlightedEffort
        let index = rows.firstIndex(where: { $0.name == name }) ?? 0
        let next = rows[(index + delta + rows.count) % rows.count].name
        if !scope.isEmpty { highlightedScope = next }
        else if column == .model { highlightedModel = next } else { highlightedEffort = next }
    }

    func chooseHighlighted() {
        if !scope.isEmpty, let choice = scope.first(where: { $0.name == highlightedScope }) { selectScope(choice) }
        else if column == .model { if shownModels.contains(where: { $0.name == highlightedModel }) { selectModel(highlightedModel) } }
        else if let choice = efforts.first(where: { $0.name == highlightedEffort }) { selectEffort(choice) }
    }

    /// A list this long gets a search field (Pi's can run to hundreds).
    static let modelSearchThreshold = 15
    var showsModelSearch: Bool { models.count > Self.modelSearchThreshold }

    /// The models the search leaves: each word found in a model's name or description, in any order.
    var shownModels: [AgentModelMenu.Choice] {
        let words = modelQuery.lowercased().split(whereSeparator: \.isWhitespace)
        guard showsModelSearch, !words.isEmpty else { return models }
        return models.filter { choice in
            let text = "\(choice.name) \(displayName(choice)) \(choice.detail)".lowercased()
            return words.allSatisfy { text.contains($0) }
        }
    }

    func cycleEffort() {
        loadHelper(cycle: true)
    }

    func abandon() {
        task?.cancel()
        task = nil
        answerTask?.cancel()
        answerTask = nil
        presented = false
    }

    func close() {
        guard !closing, presented else { return }
        // Closing is what sends the change the thumbs show; the picker finishes with its readback.
        if interaction == nil, trackTarget != nil || trackSending {
            closing = true
            presented = false
            sendWaitingChange()
            return
        }
        let interrupted = loading || interaction != nil
        closing = true
        abandon()
        finished(interrupted)
    }

    private func run(_ operation: @escaping @MainActor () async throws -> Void) {
        guard !loading, presented else { return }
        loading = true; error = nil
        task = Task { [weak self] in
            do { try Task.checkCancellation(); try await operation() }
            catch is CancellationError { }
            catch LinkError.lost { } // the connection ended: its owner reports that and reconnects
            catch { self?.cache.invalidate(); self?.error = error.localizedDescription }
            self?.loading = false
            if self?.closing != true { self?.task = nil }
        }
    }

    private func marked(_ choices: [AgentModelMenu.Choice], current: (AgentModelMenu.Choice) -> Bool) -> [AgentModelMenu.Choice] {
        choices.map { .init(number: $0.number, name: $0.name, detail: $0.detail, current: current($0), isDefault: $0.isDefault, effortValue: $0.effortValue) }
    }

    private func showEfforts(_ choices: [AgentModelMenu.Choice], for model: String) {
        selectedModel = model; highlightedModel = model; scope = []
        efforts = marked(choices) { model == currentModel && $0.effort == currentEffort }
        highlightedEffort = efforts.first(where: \.current)?.name
            ?? efforts.first(where: \.isDefault)?.name ?? efforts.first?.name ?? ""
    }
}

// MARK: The tracks

extension ChatModelPicker {
    enum TrackCaption: Equatable {
        /// What the track's two ends mean.
        case ends(String, String)
        /// What the stop under the pointer or the thumb is.
        case detail(String)
        case failure(String)
    }

    struct TrackStop: Equatable, Identifiable {
        let id: String
        /// The stop's label: the family or the level.
        var title: String { id }
        /// The header's value: the model's full ID, or the level.
        let value: String
        let detail: String
        /// False: hatched and inert, a level the shown model lacks.
        let available: Bool
    }

    /// One row as it is drawn: its header, its track and its caption.
    struct TrackState: Equatable {
        let title: String
        let stops: [TrackStop]
        var current: Int?
        /// A stop the thumb left and may return to: a dashed outline.
        var ghost: Int?
        /// Asked for, not confirmed by the agent yet.
        var unconfirmed = false
        var dimmed = false
        var disabled = false
        var value: String
        var valueMuted = false
        var shield = false
        var note: String?
        var caption: TrackCaption
    }

    var showsTracks: Bool { ladder != nil && scope.isEmpty }
    /// The agent's list is known and nothing is being read.
    var trackReady: Bool { ladderKnown && !loading }
    private var shownChoice: TrackChoice? { trackTarget ?? trackConfirmed }
    private var shownRung: ChatModelLadder.Rung? { shownChoice.flatMap { ladder?.rung(family: $0.rung) } }
    var securityOn: Bool { shownChoice != nil && shownChoice?.rung == ladder?.security?.family }
    var trackWasEffort: String? { trackBroughtFrom ?? trackSettledFrom }

    var securityLine: String {
        if securityCommandSent != nil { return "Sent. See Terminal." }
        guard securityOn else { return trackChatOnly ? "For security work. This chat only." : "For security work." }
        return trackReturnRung.flatMap { ladder?.rung(family: $0)?.label }.map { "Off returns to \($0)." } ?? "On."
    }

    /// The footer's words while something is read or a change is pending; nil shows the key hints.
    var trackStatus: String? {
        if loading { return "Reading agent choices…" }
        if let command = securityCommandRunning { return "Sending \(command)…" }
        guard let target = trackTarget else { return nil }
        guard trackSending else { return "Applies when closed" }
        if target.rung != trackConfirmed?.rung, let rung = ladder?.rung(family: target.rung) { return "Switching to \(rung.label)…" }
        return target.effort.map { "Setting effort to \($0)…" }
    }

    func trackState(_ row: TrackRow, hover: Int? = nil) -> TrackState {
        var state = row == .effort ? effortTrack(hover: hover) : modelTrack(hover: hover)
        if error != nil, row == trackFailedRow ?? .model, let error { state.caption = .failure(error) }
        return state
    }

    private func modelTrack(hover: Int?) -> TrackState {
        let stops = (ladder?.rungs ?? []).map { TrackStop(id: $0.family, value: $0.label, detail: $0.description, available: true) }
        let on = securityOn, moved = trackTarget != nil && trackTarget?.rung != trackConfirmed?.rung
        let current = on ? nil : stops.firstIndex { $0.id == shownChoice?.rung }
        var state = TrackState(title: "MODEL", stops: stops, current: current,
                               ghost: stops.firstIndex { $0.id == (on ? trackReturnRung : moved ? trackConfirmed?.rung : nil) },
                               unconfirmed: moved && !on, dimmed: on, value: shownRung?.label ?? "", shield: on,
                               caption: .ends("faster", "smarter"))
        if on { state.caption = .detail("Off the ladder. A stop here turns it off.") }
        else { point(&state, at: pointed(.model, hover: hover, in: stops), hover: hover) }
        return state
    }

    private func effortTrack(hover: Int?) -> TrackState {
        let shown = shownRung, level = shownChoice?.effort
        let choices = shown.flatMap { trackEfforts[$0.family] }, levels = choices.map(ChatModelLadder.levels)
        let known = (ladder?.all ?? []).compactMap { trackEfforts[$0.family].map(ChatModelLadder.levels) }
        let stops = ChatModelLadder.union(known + [level.map { [$0] } ?? []]).map { name in
            TrackStop(id: name, value: name, detail: choices?.first { $0.effort == name }?.detail ?? "", available: levels?.contains(name) ?? true)
        }
        let moved = trackTarget != nil && trackTarget?.effort != trackConfirmed?.effort
        var state = TrackState(title: "EFFORT", stops: stops, current: stops.firstIndex { $0.id == level },
                               ghost: stops.firstIndex { $0.id == trackWasEffort ?? (moved ? trackConfirmed?.effort : nil) },
                               unconfirmed: moved, disabled: levels?.isEmpty == true, value: level ?? "default",
                               note: trackWasEffort.map { "was \($0)" }, caption: .ends("quicker", "more thorough"))
        if let hover, stops.indices.contains(hover), !stops[hover].available, let shown, let levels, let first = levels.first, let last = levels.last {
            let below = (stops.firstIndex { $0.id == first } ?? 0) > hover
            state.caption = .detail("\(shown.label) \(below ? "starts at \(first)" : "stops at \(last)").")
        } else { point(&state, at: pointed(.effort, hover: hover, in: stops), hover: hover) }
        return state
    }

    /// The stop a held thumb is nearest to, else the one under the pointer.
    private func pointed(_ row: TrackRow, hover: Int?, in stops: [TrackStop]) -> Int? {
        if let held = trackHeld, held.row == row { return nearest(held.place, in: stops) }
        return hover
    }

    private func nearest(_ place: Double, in stops: [TrackStop]) -> Int? {
        stops.indices.filter { stops[$0].available }.min { abs(Double($0) - place) < abs(Double($1) - place) }
    }

    private func point(_ state: inout TrackState, at stop: Int?, hover: Int?) {
        guard let stop, state.stops.indices.contains(stop) else { return }
        state.value = state.stops[stop].value
        state.valueMuted = trackHeld == nil && stop != state.current
        if !state.stops[stop].detail.isEmpty { state.caption = .detail(state.stops[stop].detail) }
    }

    func moveTrackRow(_ delta: Int, wrapping: Bool = false) {
        keyboardFocus = true
        let rows: [TrackRow] = [.model, .effort] + (ladder?.security == nil ? [] : [.security])
        let index = (rows.firstIndex(of: trackRow) ?? 0) + delta
        trackRow = wrapping ? rows[(index + rows.count) % rows.count] : rows[min(max(index, 0), rows.count - 1)]
        if trackRow != .security { column = trackRow == .model ? .model : .effort }
    }

    /// An arrow key or VoiceOver: the thumb moves; like every change, it goes when the popover closes.
    func stepTrack(_ delta: Int, row: TrackRow? = nil) {
        if row == nil { keyboardFocus = true }
        let row = row ?? trackRow
        guard trackReady, row != .security else { return }
        let state = trackState(row)
        guard !state.dimmed, !state.disabled, let current = state.current else { return }
        var index = current + delta
        while state.stops.indices.contains(index), !state.stops[index].available { index += delta }
        guard state.stops.indices.contains(index) else { return }
        moveTrack(row, to: state.stops[index].id)
    }

    /// A click. The chosen stop and a hatched one do nothing.
    func chooseTrackStop(_ row: TrackRow, at index: Int) {
        keyboardFocus = false
        guard trackReady, row != .security else { return }
        let state = trackState(row)
        guard !state.disabled, state.stops.indices.contains(index), state.stops[index].available, index != state.current else { return }
        moveTrack(row, to: state.stops[index].id)
    }

    func pressTrack(_ row: TrackRow, at place: Double) {
        keyboardFocus = false
        guard trackReady, row != .security else { return }
        let state = trackState(row)
        guard !state.dimmed, !state.disabled, !state.stops.isEmpty else { return }
        trackHeld = TrackHeld(row: row, place: place)
    }

    func dragTrack(to place: Double) { trackHeld?.place = place }

    /// Release picks the nearest stop the model has; a press that did not move is a click.
    func releaseTrack(_ row: TrackRow, at place: Double, moved: Bool) {
        let held = trackHeld
        trackHeld = nil
        let state = trackState(row)
        if state.dimmed { if !moved { chooseTrackStop(row, at: Int(place.rounded())) }; return }
        guard held != nil else { return }
        if !moved { chooseTrackStop(row, at: Int(place.rounded())) }
        else if let stop = nearest(place, in: state.stops) { chooseTrackStop(row, at: stop) }
    }

    func toggleSecurity() {
        guard trackReady, let security = ladder?.security else { return }
        guard securityOn else { moveTrack(.model, to: security.family); return }
        if let back = trackReturnRung { moveTrack(.model, to: back) }
    }

    /// Whether the security command's button can act: nothing else is on its way to the agent's menus.
    var canRunSecurityCommand: Bool { trackReady && !trackSending && trackTarget == nil }

    /// The button beside the security switch. Only ever from a press: choosing a model never sends it.
    func runSecurityCommand() {
        guard canRunSecurityCommand, let command = ladder?.securityCommand?.text else { return }
        error = nil; trackFailedRow = nil; trackChangedRow = .model; securityCommandSent = nil
        securityCommandRunning = command
        trackSending = true
        task = Task { [weak self] in
            do {
                guard let self else { return }
                try await transport.command(command)
                try Task.checkCancellation()
                securityCommandSent = command
                trackAnnouncement = "Sent \(command)"
            } catch is CancellationError {
            } catch { self?.report(error.localizedDescription) }
            guard let self else { return }
            securityCommandRunning = nil
            trackSending = false
            guard !Task.isCancelled else { return }
            if closing { finished(self.error != nil) } else { task = nil }
        }
    }

    /// Esc: puts a held thumb back, then a change still waiting; with nothing waiting it closes.
    func escapeTrack() {
        if trackHeld != nil { trackHeld = nil; return }
        guard trackTarget != nil else { close(); return }
        trackTarget = trackInFlight
        if trackInFlight == nil { trackWantedEffort = trackConfirmed?.effort; trackBroughtFrom = nil }
    }

    /// The model or effort changed elsewhere while the popover is open (Terminal's /model): the thumbs follow.
    func followSession(model: String, effort: String?) {
        guard ladderKnown, trackTarget == nil, !trackSending, let rung = ladder?.rung(reported: model) else { return }
        let level = effort ?? (rung.family == trackConfirmed?.rung ? trackConfirmed?.effort : nil)
        let next = TrackChoice(rung: rung.family, effort: level)
        guard next != trackConfirmed else { return }
        currentModel = rung.choice.name; currentEffort = level
        trackConfirmed = next; trackWantedEffort = level
        noteRung(rung)
        if let choices = trackEfforts[rung.family] { adoptCurrentEffort(choices) }
        else { run { try await self.readCurrentLevels() } }
    }

    private func showProvisionalTracks() {
        guard tracksAllowed, let found = ChatModelLadder.provisional(model: currentModel), let rung = found.all.first else { return }
        ladder = found
        trackConfirmed = TrackChoice(rung: rung.family, effort: currentEffort)
        trackWantedEffort = currentEffort
    }

    /// Whether the catalog is a ladder holding the current model: the choice between tracks and lists.
    private func adoptLadder() -> Bool {
        guard tracksAllowed, let found = ChatModelLadder(models),
              let rung = found.rung(reported: currentModel) ?? found.rung(reported: currentModelID) else {
            ladder = nil; ladderKnown = false; trackConfirmed = nil
            return false
        }
        ladder = found; ladderKnown = true
        trackConfirmed = TrackChoice(rung: rung.family, effort: currentEffort)
        trackWantedEffort = currentEffort
        for each in found.all { if let cached = cache.efforts(for: each.choice.name) { trackEfforts[each.family] = cached } }
        noteRung(rung)
        if !found.rungs.contains(where: { $0.family == trackReturnRung }) {
            // Already on the security model when it opened: the agent's default if that is a rung, else the strongest.
            trackReturnRung = (found.rungs.first(where: \.isDefault) ?? found.rungs.last)?.family
        }
        return true
    }

    private func noteRung(_ rung: ChatModelLadder.Rung) {
        guard rung.family != ladder?.security?.family else { return }
        trackReturnRung = rung.family
        rememberRung(rung.family)
    }

    /// Whether the current model's levels are known; if so its level is read from them when the agent named none.
    private func seedLevels(_ rung: ChatModelLadder.Rung) -> Bool {
        guard let choices = trackEfforts[rung.family] else { return false }
        adoptCurrentEffort(choices)
        return true
    }

    /// Claude names the effort only when it differs from the model's default; its menu shows it.
    private func adoptCurrentEffort(_ choices: [AgentModelMenu.Choice]) {
        guard trackConfirmed?.effort == nil, let level = (choices.first(where: \.current) ?? choices.first(where: \.isDefault))?.effort,
              level != "default" else { return }
        currentEffort = level
        trackConfirmed?.effort = level
        trackWantedEffort = level
    }

    private func readCurrentLevels() async throws {
        guard let rung = trackConfirmed.flatMap({ ladder?.rung(family: $0.rung) }) else { return }
        adoptCurrentEffort(try await levelChoices(rung))
    }

    private func levelChoices(_ rung: ChatModelLadder.Rung) async throws -> [AgentModelMenu.Choice] {
        if let known = trackEfforts[rung.family] { return known }
        let menu = try await transport.efforts(rung.choice.name)
        try Task.checkCancellation()
        let choices = HelperChat.ModelTransport.choices(menu, detail: .description)
        cache.store(efforts: choices, for: rung.choice.name)
        trackEfforts[rung.family] = choices
        return choices
    }

    /// Moves a thumb. A model keeps the effort if it has that level and brings it down otherwise, so both go together.
    private func moveTrack(_ row: TrackRow, to stop: String) {
        guard var next = shownChoice else { return }
        error = nil; trackFailedRow = nil; trackChangedRow = row; securityCommandSent = nil
        if row == .effort {
            trackWantedEffort = stop; trackBroughtFrom = nil; trackSettledFrom = nil
            next.effort = stop
        } else {
            next.rung = stop
            next = broughtDown(next)
        }
        // Back where it started, with nothing on its way: nothing to send.
        trackTarget = next == trackConfirmed && !trackSending ? nil : next
    }

    private func broughtDown(_ choice: TrackChoice) -> TrackChoice {
        guard let choices = trackEfforts[choice.rung] else { return choice }
        var next = choice
        let levels = ChatModelLadder.levels(choices)
        // With no level to keep (the last model had none) and no default row, a middle one: Claude refuses none.
        let wanted = trackWantedEffort ?? choices.first(where: \.isDefault)?.effort ?? "high"
        next.effort = ChatModelLadder.broughtDown(wanted, to: levels)
        trackBroughtFrom = trackWantedEffort != nil && next.effort != nil && next.effort != wanted ? wanted : nil
        return next
    }

    /// One request at a time: a change made during one waits for its readback, and the latest wins.
    func sendWaitingChange() {
        guard !trackSending, trackTarget != nil else { return }
        trackSending = true
        task = Task { [weak self] in await self?.sendTrack() }
    }

    private func sendTrack() async {
        do {
            while let wanted = trackTarget {
                guard let rung = ladder?.rung(family: wanted.rung) else { break }
                let levels = ChatModelLadder.levels(try await levelChoices(rung))
                try Task.checkCancellation()
                guard trackTarget == wanted else { continue }
                let sending = broughtDown(wanted)
                trackTarget = sending
                if sending == trackConfirmed { trackTarget = nil; break }
                trackInFlight = sending; trackAnswered = false
                let observed = try await transport.select(rung.choice.name, levels.isEmpty ? nil : sending.effort)
                try Task.checkCancellation()
                settleTrack(observed, sent: sending, rung: rung)
                trackInFlight = nil
            }
        } catch is CancellationError {
            trackInFlight = nil
        } catch {
            failTrack(error.localizedDescription)
        }
        trackSending = false
        loading = false
        guard !Task.isCancelled else { return }
        if closing { finished(self.error != nil) } else { task = nil }
    }

    /// Only the agent's state confirms a choice. One that names something else puts the thumb where it says.
    private func settleTrack(_ observed: (model: String, effort: String?), sent: TrackChoice, rung: ChatModelLadder.Rung) {
        let reported = ladder?.rung(reported: observed.model)
        confirmed(observed.model, observed.effort)
        guard reported?.family == rung.family, observed.effort == nil || sent.effort == nil || observed.effort == sent.effort else {
            if let reported {
                currentModel = reported.choice.name; currentEffort = observed.effort
                trackConfirmed = TrackChoice(rung: reported.family, effort: observed.effort ?? (reported.family == trackConfirmed?.rung ? trackConfirmed?.effort : nil))
                noteRung(reported)
            }
            let asked = sent.rung == trackConfirmed?.rung ? "set effort to \(sent.effort ?? "default")" : "switch to \(rung.label)"
            trackTarget = nil; trackWantedEffort = trackConfirmed?.effort; trackBroughtFrom = nil
            // A question the user answered no to is no failure.
            if !trackAnswered { report("Couldn't \(asked).") }
            return
        }
        cache.rememberAlias(observed.model, menuName: rung.choice.name)
        currentModel = rung.choice.name; currentEffort = observed.effort ?? sent.effort
        trackConfirmed = TrackChoice(rung: rung.family, effort: currentEffort)
        noteRung(rung)
        trackAnnouncement = [rung.label, currentEffort].compactMap(\.self).joined(separator: ", ")
        guard trackTarget == sent else { return }
        trackTarget = nil
        trackWantedEffort = currentEffort
        if let from = trackBroughtFrom { trackSettledFrom = from; trackBroughtFrom = nil }
    }

    private func failTrack(_ message: String) {
        cache.invalidate()
        trackInFlight = nil; trackTarget = nil; trackWantedEffort = trackConfirmed?.effort; trackBroughtFrom = nil
        report(message)
    }

    private func report(_ message: String) {
        error = message
        trackFailedRow = trackChangedRow == .effort ? .effort : .model
        trackAnnouncement = message
    }
}
