import DispatchCore
import Dictation
import SwiftUI

/// Settings (G1): appearance and the colour scheme, the terminal's font (G2), size, line spacing and contrast, chat's
/// font (G3) and dictation, notifications (G5) and background refresh, Hosts (host colours, unsafe pastes; a host's own
/// choices are in Edit host), the Apple Watch, and last Remove all data. Opened from the end of
/// Spaces' edit mode, beside Add host, where hosts are managed: the headers of M2a and M3a stay as the mockup draws them.
struct SettingsView: View {
    let composition: MobileComposition
    @Bindable var settings: MobileSettings
    @Environment(HostSessions.self) private var sessions
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    /// The removal waiting for confirmation: everything, or everything but the SSH keys.
    /// The chat log's files, to share; read as Settings opens.
    @State private var chatLogs = ChatLog.shared.files
    @State private var confirmingRemoval: MobileComposition.Removal?
    /// Why background refresh stayed off (notifications not allowed).
    @State private var refreshNote: String?
    @AppStorage(MobileSettings.gitBranchesKey) private var showGitBranches = false
    @AppStorage(MobileSettings.agentRowLinesKey) private var agentRowLines = 2
    /// The pushed screens (G2 to G5, and Color scheme).
    @State private var path: [Route]

    private var safetyOverview: some View {
        DisclosureGroup("Safety overview") {
            ForEach(sessions.ordered) { session in
                VStack(alignment: .leading, spacing: 4) {
                    Text(session.host.name).bold()
                    Text("Saved · \(HelperGrant.summary(Set(HelperGrant.selected(session.host))))")
                    if session.link.isConnected {
                        if session.isPlain {
                            Text("Live · SSH only")
                        } else if session.route != nil {
                            Text("Live · \(HelperGrant.summary(session.routeCapabilities))")
                        } else {
                            Text("Waiting for helper")
                        }
                    } else {
                        Text("No connected session")
                    }
                }
            }
            SafetyHistoryView()
            Text("Commands keep the account’s access. Installed hooks, remote files and queued work may remain after disconnect.")
            Text(settings.backgroundRefresh ? "Background refresh on for eligible Chat hosts" : "Background refresh off")
            if let watch = composition.watch {
                Text(Self.watchFooter(watch.status.pairing))
            }
            Text("\(sessions.keys.keys.count) SSH keys · \(composition.cache.entries.count) cached hosts")
            Text(settings.chatKeepHistory ? "Chat history saving on" : "Chat history saving off")
            Text("Host settings, login secrets, drafts and cached conversation summaries can persist separately.")
            Text(settings.notificationText ? "Notification previews on" : "Notification previews off")
            Text(settings.allowProgramClipboard ? "Plain SSH clipboard writes on" : "Plain SSH clipboard writes off")
            Text(settings.autoApproveUnsafePastes ? "Unsafe pastes approved automatically" : "Unsafe pastes ask first")
        }
    }

    /// Settings' pushed screens.
    enum Route: Hashable {
        case terminalFont, terminalScheme, chatFont, notifications
    }

    init(composition: MobileComposition) {
        self.composition = composition
        settings = composition.settings
        _path = State(initialValue: Self.initialPath)
    }

    /// Screenshot launches (Debug): `-DispatchSettingsShow G2|G3|G5|scheme` opens that screen (G1: Settings itself).
    private static var initialPath: [Route] {
        #if DEBUG
        switch UserDefaults.standard.string(forKey: "DispatchSettingsShow") {
        case "G2": return [.terminalFont]
        case "G3": return [.chatFont]
        case "G5": return [.notifications]
        case "scheme": return [.terminalScheme]
        default: return []
        }
        #else
        return []
        #endif
    }

    var body: some View {
        NavigationStack(path: $path) {
            Form {
                Group {
                    Section {
                        Picker("Appearance", selection: $settings.appearance) {
                            ForEach(MobileSettings.Appearance.allCases) { Text($0.title).tag($0) }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                        NavigationLink(value: Route.terminalScheme) {
                            LabeledContent("Color scheme") { Text(TerminalSchemes.title(settings[schemeDark: colorScheme == .dark])) }
                        }
                        // As the Mac's: on picks red-green, the most common; the picker below refines it.
                        Toggle("Colorblind-friendly", isOn: Binding(get: { settings.colorVision != .typical },
                                                                    set: { settings.colorVision = $0 ? .redGreen : .typical }))
                        if settings.colorVision != .typical {
                            Picker("Color blindness", selection: $settings.colorVision) {
                                ForEach([ColorVision.redGreen, .blueYellow]) { Text($0.title).tag($0) }
                            }
                        }
                    } header: {
                        Text("Appearance")
                    } footer: {
                        if settings.colorVision != .typical {
                            Text("Changes host colors, diffs and the color schemes listed (\(settings.colorVision.detail)).")
                        }
                    }

                    Section {
                        NavigationLink(value: Route.terminalFont) {
                            LabeledContent("Font") { Text(settings.terminalFont) }
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            LabeledContent("Font size") { Text(MobileSettings.fontSizeLabel(settings.terminalFontSize)).monospacedDigit() }
                            Slider(value: $settings.terminalFontSize, in: MobileSettings.fontSizeRange, step: 1) {
                                Text("Font size")
                            } minimumValueLabel: {
                                Image(systemName: "textformat.size.smaller")
                            } maximumValueLabel: {
                                Image(systemName: "textformat.size.larger")
                            }
                            .accessibilityValue(MobileSettings.fontSizeLabel(settings.terminalFontSize))
                        }
                        // The terminal's rows and chat's lines together, as on the Mac.
                        Picker("Line spacing", selection: $settings.lineSpacing) {
                            ForEach(LineSpacing.allCases) { Text($0.title).tag($0) }
                        }
                        Picker("Improve text contrast", selection: $settings.textContrast) {
                            ForEach(TextContrast.allCases) { Text($0.title).tag($0) }
                        }
                    } header: {
                        Text("Terminal")
                    } footer: {
                        Text("Pinching a terminal changes the size too.")
                    }

                    Section {
                        NavigationLink(value: Route.chatFont) {
                            LabeledContent("Font") { Text(settings.chatFont.rawValue) }
                        }
                        Picker("While the agent works", selection: $settings.chatSendWhileWorking) {
                            ForEach(ChatSendWhileWorking.allCases) { Text($0.title).tag($0) }
                        }
                        .accessibilityIdentifier("settings-chat-send-while-working")
                        Picker("Open agents in", selection: $settings.chatAgentStart) {
                            ForEach(ChatAgentStart.allCases) { Text($0.title).tag($0) }
                        }
                        .accessibilityIdentifier("settings-chat-agent-start")
                        Picker("Agent rows", selection: $agentRowLines) {
                            Text("2 lines").tag(2)
                            Text("3 lines").tag(3)
                        }
                        .accessibilityIdentifier("settings-agent-row-lines")
                        Toggle("Keep history on this iPhone", isOn: $settings.chatKeepHistory)
                            .accessibilityIdentifier("settings-chat-keep-history")
                            .onChange(of: settings.chatKeepHistory) { _, keep in
                                if !keep { composition.conversations.archive?.removeAll() }
                            }
                        Toggle("Keep a chat log", isOn: $settings.chatLog)
                            .accessibilityIdentifier("settings-chat-log")
                            .onChange(of: settings.chatLog) { chatLogs = ChatLog.shared.files }
                        if !chatLogs.isEmpty {
                            ShareLink(items: chatLogs) { Text("Share chat log") }
                                .accessibilityIdentifier("settings-chat-log-share")
                        }
                        NavigationLink {
                            DictationSettingsView(settings: settings)
                        } label: {
                            LabeledContent("Dictation") {
                                Text(settings.dictationEngine.label(whisper: settings.whisperModel))
                            }
                        }
                        NavigationLink {
                            SpeechVoiceSettingsView(settings: settings)
                        } label: {
                            LabeledContent("Voice") { Text(SpeechVoice.label(settings.speechVoice)) }
                        }
                        .accessibilityIdentifier("settings-chat-voice")
                    } header: {
                        Text("Chat")
                    } footer: {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Queue sends after the turn, Steer into it. Hold Send for the other.")
                            Text("History keeps chats readable while a host is offline. Turning it off deletes it.")
                            Text("The log says when a message was sent, refused or retried and why, never what it said. It stays on this iPhone unless you share it.")
                        }
                    }

                    Section {
                        NavigationLink(value: Route.notifications) {
                            LabeledContent("Notifications") { Text(settings.notificationSummary) }
                        }
                        Toggle("Background refresh", isOn: Binding(get: { settings.backgroundRefresh }, set: { enabled in
                            refreshNote = nil
                            Task {
                                let now = await composition.refresh?.setEnabled(enabled) ?? false
                                if enabled, !now {
                                    refreshNote = "Allow notifications for Dispatch in the Settings app to use background refresh."
                                }
                            }
                        }))
                    } footer: {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("Connects to hosts with Chat on about every 15 minutes, as iOS allows. Hosts with a Secure Enclave key are skipped: they need Face ID.")
                            if let refreshNote { Text(refreshNote).foregroundStyle(.red) }
                        }
                    }

                    Section {
                        safetyOverview
                        if !sessions.ordered.isEmpty {
                            Toggle("Color-code hosts", isOn: $settings.showHostColors)
                        }
                        Toggle("Show git branches", isOn: $showGitBranches)
                            .accessibilityIdentifier("settings-git-branches")
                        Toggle("Plain SSH programs can copy", isOn: $settings.allowProgramClipboard)
                        Toggle("Automatically approve unsafe pastes", isOn: $settings.autoApproveUnsafePastes)
                            .accessibilityIdentifier("settings-auto-approve-unsafe-pastes")
                    } header: {
                        Text("Hosts")
                    } footer: {
                        Text("Unsafe pastes could run commands immediately. They ask first unless approved automatically.")
                    }

                    if let watch = composition.watch {
                        Section {
                            LabeledContent("Apple Watch") { Text(watch.status.pairing.label) }
                        } footer: {
                            Text(Self.watchFooter(watch.status.pairing))
                        }
                    }

                    Section {
                        ForEach(MobileComposition.Removal.allCases) { removal in
                            Button(removal.title, role: .destructive) { confirmingRemoval = removal }
                        }
                    } footer: {
                        Text("Removes Dispatch’s data from this \(MobileDevice.name). Nothing changes on your hosts.")
                    }
                    .confirmationDialog(confirmingRemoval.map { $0.title + "?" } ?? "", isPresented: Binding(
                        get: { confirmingRemoval != nil }, set: { if !$0 { confirmingRemoval = nil } }
                    ), titleVisibility: .visible, presenting: confirmingRemoval) { removal in
                        Button(removal.title, role: .destructive) {
                            composition.removeAllData(keepingKeys: removal == .keepingKeys)
                            dismiss()
                        }
                    } message: { removal in
                        Text(removal.message)
                    }
                }
                // The cards (`Color.groupedRow`), also in a sheet, whose own rows are a shade lighter.
                .listRowBackground(Color.groupedRow)
            }
            // The canvas, as Spaces': black in dark (the mockup's G1).
            .scrollContentBackground(.hidden)
            .background(Color.canvas)
            .navigationTitle("Settings")
            .navigationDestination(for: Route.self) { route in
                switch route {
                case .terminalFont: TerminalFontSettingsView(settings: settings)
                case .terminalScheme: TerminalSchemeSettingsView(settings: settings)
                case .chatFont: ChatFontSettingsView(settings: settings)
                case .notifications: NotificationSettingsView(composition: composition)
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
    }
}

extension SettingsView {
    /// Under the Apple Watch row (docs/watch.md, Consent): uninstalling the watch app is the off switch.
    static func watchFooter(_ pairing: WatchPairing) -> String {
        switch pairing {
        case .notPaired: "Pair an Apple Watch to answer agents from your wrist."
        case .notInstalled: "Install Dispatch from the Watch app to answer agents from your wrist."
        case .installed: "Opening a conversation on the watch connects its host from this iPhone, also in the background. To stop that, remove Dispatch from the watch."
        }
    }
}

extension MobileComposition {
    /// Settings' two removals.
    enum Removal: String, CaseIterable, Identifiable {
        case everything, keepingKeys
        var id: Self { self }
        var title: String {
            switch self { case .everything: "Remove all data"; case .keepingKeys: "Remove all data except SSH keys" }
        }
        var message: String {
            switch self {
            case .everything: "Removes every host, the keys and passwords in the Keychain, trusted host keys, decision history, read markers, cached lists, drafts, queued messages and remembered models from this \(MobileDevice.name). Nothing changes on your hosts."
            case .keepingKeys: "Removes every host, their passwords, trusted host keys, decision history, read markers, cached lists, drafts, queued messages and remembered models from this \(MobileDevice.name). Your SSH keys and their passphrases stay, for new hosts. Nothing changes on your hosts."
            }
        }
    }

    /// Settings' Remove all data: every host (its session ends, its password goes), every key and Keychain secret, the
    /// trusted host keys, the seen markers and mutes, the cache, drafts and the outbox, the transcripts kept in memory and saved (`chat-history`),
    /// the remembered agents and models (`ChatModelMemory`) and Spaces' per-host values (recent space, collapsed hosts, space order: `spaces.json`, and
    /// any left in UserDefaults by an older build); background refresh turns off and its notifications and the badge
    /// go. Appearance, the theme, the fonts and font sizes, the notification switches and Spaces' menu stay. `keepingKeys`: the SSH keys, their Keychain items (private keys and
    /// passphrases) stay too; host passwords still go.
    func removeAllData(keepingKeys: Bool = false) {
        settings.backgroundRefresh = false
        refresh?.schedule()
        refresh?.notifier.removeAll()
        for record in hosts.store.hosts { hosts.remove(record.id) }
        hosts.knownHosts.removeAll()
        hosts.keyLogins.removeAll()
        // What the Keychain refuses is said in Spaces, where Settings closes to, with Retry (`KeyStore.removalError`).
        hosts.keys.removeAllSecrets(keepingKeys: keepingKeys)
        conversations.markers.removeAll()
        conversations.outbox.removeAll()
        // Gone with their hosts already (`ChatConversations.remove`); the saved copies too, and any left.
        conversations.forgetTranscripts()
        conversations.archive?.removeAll()
        for key in conversations.drafts.buckets.keys { conversations.drafts.remove(key) }
        conversations.drafts.flush()
        cache.removeAll()
        modelMemory.removeAll()
        tabs.removeDeviceState()
        SafetyHistory.shared.erase()
        ChatLog.shared.clear()
        MobileFiles.removeUnreadable()
        AppLocalStores.wipeAll()
    }
}
