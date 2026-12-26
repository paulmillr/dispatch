import DispatchCore
import SwiftUI

/// Settings (G1): light or dark, the colour scheme, the terminal's font (G2) and its size, then a screen each for the rest
/// of Appearance, Chat, Notifications and Privacy & data (`SettingsScreens.swift`); a host's own choices are in Edit host. Opened from Spaces' edit mode, in the bar before
/// Done.
struct SettingsView: View {
    let composition: MobileComposition
    @Bindable var settings: MobileSettings
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    /// The pushed screens.
    @State private var path: [Route]

    /// Settings' pushed screens.
    enum Route: Hashable {
        case terminalScheme, terminalFont, appearance, chatFont, chat, notifications, privacy
    }

    init(composition: MobileComposition) {
        self.composition = composition
        settings = composition.settings
        _path = State(initialValue: Self.initialPath)
    }

    /// Screenshot launches (Debug): `-DispatchSettingsShow scheme|appearance|G2|G3|chat|G5|privacy` opens that
    /// screen (G1: Settings itself).
    private static var initialPath: [Route] {
        #if DEBUG
        switch UserDefaults.standard.string(forKey: "DispatchSettingsShow") {
        case "appearance": return [.appearance]
        case "scheme": return [.terminalScheme]
        case "G2": return [.terminalFont]
        case "G3": return [.appearance, .chatFont]
        case "chat": return [.chat]
        case "G5": return [.notifications]
        case "privacy": return [.privacy]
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
                        Picker("Light or dark", selection: $settings.appearance) {
                            ForEach(MobileSettings.Appearance.allCases) { Text($0.title).tag($0) }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                        NavigationLink(value: Route.terminalScheme) {
                            LabeledContent("Color scheme") { Text(TerminalSchemes.title(settings[schemeDark: colorScheme == .dark])) }
                        }
                        NavigationLink(value: Route.terminalFont) {
                            LabeledContent("Terminal font") { Text(settings.terminalFont) }
                        }
                        VStack(alignment: .leading, spacing: 4) {
                            LabeledContent("Font size") { Text(MobileSettings.fontSizeLabel(settings.terminalFontSize)).monospacedDigit() }
                            Slider(value: $settings.terminalFontSize, in: MobileSettings.fontSizeRange, step: 1) {
                                Text("Terminal font size")
                            } minimumValueLabel: {
                                Image(systemName: "textformat.size.smaller")
                            } maximumValueLabel: {
                                Image(systemName: "textformat.size.larger")
                            }
                            .accessibilityValue(MobileSettings.fontSizeLabel(settings.terminalFontSize))
                        }
                    }
                    Section {
                        NavigationLink("Appearance", value: Route.appearance)
                        NavigationLink("Chat", value: Route.chat)
                        NavigationLink(value: Route.notifications) {
                            LabeledContent("Notifications") { Text(settings.notificationSummary) }
                        }
                        NavigationLink("Privacy & data", value: Route.privacy)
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
                case .appearance: LooksSettingsView(settings: settings)
                case .terminalScheme: TerminalSchemeSettingsView(settings: settings)
                case .terminalFont: TerminalFontSettingsView(settings: settings)
                case .chatFont: ChatFontSettingsView(settings: settings)
                case .chat: ChatSettingsView(settings: settings)
                case .notifications: NotificationSettingsView(composition: composition)
                case .privacy: PrivacySettingsView(composition: composition, settings: settings, removed: { dismiss() })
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
        /// What both take, and what the second leaves.
        static var message: String {
            "Removes every host, their passwords, trusted host keys, decision history, read markers, cached lists, drafts, queued messages and remembered models from this \(MobileDevice.name). Your SSH keys and their passphrases go too, unless you keep them for new hosts. Nothing changes on your hosts."
        }
    }

    /// Settings' Remove all data: every host (its session ends, its password goes), every key and Keychain secret, the
    /// trusted host keys, the seen markers and mutes, the cache, drafts and the outbox, the transcripts kept in memory and saved (`chat-history`), unsaved edits of files (`file-edits`),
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
        FileEditRecovery.shared.removeAll()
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
