import DispatchCore
import Dictation
import SwiftUI

// Settings' screens (`SettingsView.Route`): Appearance, Text, Chat, Privacy & data; Notifications has its own file.

/// A pushed Settings screen: its cards (`Color.groupedRow`, also in a sheet, whose own rows are a shade lighter) on the
/// canvas, under an inline title.
struct SettingsScreen<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    var body: some View {
        Form {
            Group { content }.listRowBackground(Color.groupedRow)
        }
        .scrollContentBackground(.hidden)
        .background(Color.canvas)
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// Settings › Appearance: the colour scheme, colours for colour blindness, and how the lists look.
struct LooksSettingsView: View {
    @Bindable var settings: MobileSettings
    @Environment(HostSessions.self) private var sessions
    @Environment(\.colorScheme) private var colorScheme
    @AppStorage(MobileSettings.gitBranchesKey) private var showGitBranches = false
    @AppStorage(MobileSettings.agentRowLinesKey) private var agentRowLines = 2

    var body: some View {
        SettingsScreen(title: "Appearance") {
            Section {
                NavigationLink(value: SettingsView.Route.terminalScheme) {
                    LabeledContent("Color scheme") { Text(TerminalSchemes.title(settings[schemeDark: colorScheme == .dark])) }
                }
                Picker("Color blindness", selection: $settings.colorVision) {
                    Text("Off").tag(ColorVision.typical)
                    ForEach([ColorVision.redGreen, .blueYellow]) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("settings-color-vision")
            } footer: {
                if settings.colorVision != .typical {
                    Text("Changes host colors, diffs and the color schemes listed (\(settings.colorVision.detail)).")
                }
            }
            Section("Lists") {
                if !sessions.ordered.isEmpty {
                    Toggle("Color-code hosts", isOn: $settings.showHostColors)
                }
                Toggle("Show git branches", isOn: $showGitBranches)
                    .accessibilityIdentifier("settings-git-branches")
                Picker("Agent rows", selection: $agentRowLines) {
                    Text("2 lines").tag(2)
                    Text("3 lines").tag(3)
                }
                .accessibilityIdentifier("settings-agent-row-lines")
            }
        }
    }
}

/// Settings › Text: the terminal's font (G2), size and contrast, chat's font (G3), and the line spacing both have.
struct TextSettingsView: View {
    @Bindable var settings: MobileSettings

    var body: some View {
        SettingsScreen(title: "Text") {
            Section {
                NavigationLink(value: SettingsView.Route.terminalFont) {
                    LabeledContent("Font") { Text(settings.terminalFont) }
                }
                .accessibilityIdentifier("settings-terminal-font")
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
                Picker("Improve text contrast", selection: $settings.textContrast) {
                    ForEach(TextContrast.allCases) { Text($0.title).tag($0) }
                }
            } header: {
                Text("Terminal")
            } footer: {
                Text("Pinching a terminal changes the size too.")
            }
            Section("Chat") {
                NavigationLink(value: SettingsView.Route.chatFont) {
                    LabeledContent("Font") { Text(settings.chatFont.rawValue) }
                }
                .accessibilityIdentifier("settings-chat-font")
            }
            // The terminal's rows and chat's lines together, as on the Mac.
            Section("Terminal and chat") {
                Picker("Line spacing", selection: $settings.lineSpacing) {
                    ForEach(LineSpacing.allCases) { Text($0.title).tag($0) }
                }
            }
        }
    }
}

/// Settings › Chat: what Send does while the agent works, where an agent opens, the code keys, dictation and the voice.
struct ChatSettingsView: View {
    @Bindable var settings: MobileSettings
    @AppStorage(MobileSettings.composerCodeKeysKey) private var codeKeys = false

    var body: some View {
        SettingsScreen(title: "Chat") {
            Section {
                Picker("While the agent works", selection: $settings.chatSendWhileWorking) {
                    ForEach(ChatSendWhileWorking.allCases) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("settings-chat-send-while-working")
                Picker("Open agents in", selection: $settings.chatAgentStart) {
                    ForEach(ChatAgentStart.allCases) { Text($0.title).tag($0) }
                }
                .accessibilityIdentifier("settings-chat-agent-start")
            }
            Section {
                Toggle("Show code keys in chat", isOn: $codeKeys)
                    .accessibilityIdentifier("settings-chat-code-keys")
            } footer: {
                Text("A row for backticks and brackets above the on-screen keyboard.")
            }
            Section("Voice") {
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
            }
        }
    }
}

/// Settings › Privacy & data: what asks before it pastes or copies, what this phone keeps, the Safety overview, and
/// Remove all data.
struct PrivacySettingsView: View {
    let composition: MobileComposition
    @Bindable var settings: MobileSettings
    /// Remove all data went through: Settings closes.
    let removed: () -> Void
    @Environment(HostSessions.self) private var sessions
    /// The chat log's files, to share; read as the screen opens.
    @State private var chatLogs = ChatLog.shared.files
    @State private var confirmingRemoval = false

    var body: some View {
        SettingsScreen(title: "Privacy & data") {
            Section {
                Toggle("Ask before unsafe pastes", isOn: Binding(get: { !settings.autoApproveUnsafePastes },
                                                                 set: { settings.autoApproveUnsafePastes = !$0 }))
                    .accessibilityIdentifier("settings-ask-unsafe-pastes")
                Toggle("Plain SSH programs can copy", isOn: $settings.allowProgramClipboard)
            } header: {
                Text("Clipboard")
            } footer: {
                Text("Unsafe pastes could run commands immediately.")
            }
            Section {
                Toggle("Keep history on this \(MobileDevice.name)", isOn: $settings.chatKeepHistory)
                    .accessibilityIdentifier("settings-chat-keep-history")
                    .onChange(of: settings.chatKeepHistory) { _, keep in
                        if !keep { composition.conversations.archive?.removeAll() }
                    }
            } header: {
                Text("Chat")
            } footer: {
                Text("Keeps chats readable while a host is offline. Turning it off deletes it.")
            }
            Section {
                Toggle("Keep a chat log", isOn: $settings.chatLog)
                    .accessibilityIdentifier("settings-chat-log")
                    .onChange(of: settings.chatLog) { chatLogs = ChatLog.shared.files }
                if !chatLogs.isEmpty {
                    ShareLink(items: chatLogs) { Text("Share chat log") }
                        .accessibilityIdentifier("settings-chat-log-share")
                }
            } footer: {
                Text("Says when a message was sent, refused or retried and why, never what it said. It stays on this \(MobileDevice.name) unless you share it.")
            }
            Section { safetyOverview }
            Section {
                Button("Remove all data…", role: .destructive) { confirmingRemoval = true }
                    .accessibilityIdentifier("settings-remove-all-data")
                    .confirmationDialog("Remove all data?", isPresented: $confirmingRemoval, titleVisibility: .visible) {
                        ForEach(MobileComposition.Removal.allCases) { removal in
                            Button(removal.title, role: .destructive) {
                                composition.removeAllData(keepingKeys: removal == .keepingKeys)
                                removed()
                            }
                        }
                    } message: {
                        Text(MobileComposition.Removal.message)
                    }
            } footer: {
                Text("Removes Dispatch’s data from this \(MobileDevice.name). Nothing changes on your hosts.")
            }
        }
    }

    /// Each host's saved and live access, the decision history, and what can stay behind (docs/security.md). The
    /// switches on this screen speak for themselves.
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
                Text(SettingsView.watchFooter(watch.status.pairing))
            }
            Text("\(sessions.keys.keys.count) SSH keys · \(composition.cache.entries.count) cached hosts")
            Text("Host settings, login secrets, drafts and cached conversation summaries can persist separately.")
            Text(settings.notificationText ? "Notification previews on" : "Notification previews off")
        }
    }
}
