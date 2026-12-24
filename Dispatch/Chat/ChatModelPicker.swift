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
    }
    @ObservationIgnored private let transport: HelperOperations
    /// Pi lists its unversioned aliases first, then hundreds of models: shown by name instead. The other agents' order is
    /// theirs (their best model first).
    @ObservationIgnored private let alphabetical: Bool
    @ObservationIgnored private var interaction: HelperChat.Interaction?
    @ObservationIgnored private var answerTask: Task<Void, Never>?

    init(id: UUID = System.uuid(), model: String, effort: String?, column: Column,
         cache: ChatModelChoicesCache = ChatModelChoicesCache(), alphabetical: Bool = false, transport: HelperOperations,
         confirmed: @escaping (String, String?) -> Void, finished: @escaping (Bool) -> Void) {
        self.id = id
        currentModelID = model
        self.cache = cache
        self.transport = transport
        self.alphabetical = alphabetical
        currentModel = model; currentEffort = effort; selectedModel = model; highlightedModel = model
        self.column = column; self.confirmed = confirmed; self.finished = finished
    }

    convenience init(model: String, effort: String?, column: Column, cache: ChatModelChoicesCache, alphabetical: Bool, helper: HelperChat,
                     confirmed: @escaping (String, String?) -> Void, finished: @escaping (Bool) -> Void) {
        self.init(model: model, effort: effort, column: column, cache: cache, alphabetical: alphabetical, transport: HelperOperations(
            catalog: { try await helper.linked().modelMenu(route: helper.route) },
            efforts: { model in try await helper.linked().modelMenu(route: helper.route, model: model) },
            select: { model, effort in
                try await HelperChat.ModelTransport.select(route: helper.route, model: model, effort: effort, set: { input in
                    try await helper.linked().choose(model: input.model ?? model, effort: input.effort, session: input.session)
                }, read: { input in
                    .init(state: try await helper.linked().refresh(session: input.session).state)
                })
            }), confirmed: confirmed, finished: finished)
        self.helper = helper
    }

    func start(cycle: Bool = false) {
        guard let name = cache.menuName(for: currentModel) ?? cachedClaudeRow(for: currentModel) else {
            loadHelper(cycle: cycle)
            return
        }
        currentModel = name; selectedModel = name; highlightedModel = name
        if !cycle, let catalog = cache.catalog {
            models = ordered(marked(catalog.models) { $0.name == currentModel })
            highlightedModel = models.first(where: { $0.name == currentModel })?.name ?? models.first?.name ?? ""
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
            self.models = self.ordered(HelperChat.ModelTransport.choices(menu, detail: .description))
            self.cache.store(models: self.models, quickModels: [])
            if let current = menu.current { self.cache.rememberAlias(self.currentModel, menuName: current) }
            self.currentModel = menu.current ?? self.currentModel
            self.selectedModel = self.currentModel
            self.highlightedModel = self.models.first(where: \.current)?.name ?? self.models.first?.name ?? ""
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

    private func ordered(_ choices: [AgentModelMenu.Choice]) -> [AgentModelMenu.Choice] {
        alphabetical ? AgentModelMenu.alphabetical(choices) : choices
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
