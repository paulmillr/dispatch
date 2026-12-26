import SwiftUI

/// Settings › Notifications (G5): which agent events notify, the sound, the agent's text in the banner, the badge,
/// background refresh and the Apple Watch (`AgentAlerts`). Notifications come from the background refresh and, while the app is open,
/// from what arrives for threads not on screen.
struct NotificationSettingsView: View {
    let composition: MobileComposition
    @Bindable var settings: MobileSettings
    /// iOS's answer: nil until asked, false when notifications are off for Dispatch in the Settings app.
    @State private var allowed: Bool?
    /// Why background refresh stayed off (notifications not allowed).
    @State private var refreshNote: String?

    init(composition: MobileComposition) {
        self.composition = composition
        settings = composition.settings
    }

    var body: some View {
        List {
            Group {
                if allowed == false {
                    Section {
                        Text("Notifications are off for Dispatch in the Settings app.")
                        Button("Open Settings") {
                            if let url = URL(string: UIApplication.openNotificationSettingsURLString) { UIApplication.shared.open(url) }
                        }
                    }
                }
                Section {
                    Toggle("Needs you", isOn: $settings.notifyNeedsYou)
                    Toggle("Finished", isOn: $settings.notifyFinished)
                    Toggle("Failed or disconnected", isOn: $settings.notifyFailed)
                } header: {
                    Text("Notify when an agent")
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Approvals and questions always notify.")
                        if !settings.backgroundRefresh {
                            Text("Background refresh is off: Dispatch notifies only while open.")
                        }
                    }
                }
                Section {
                    Picker("Sound", selection: $settings.notificationSound) {
                        ForEach(NotificationSound.allCases) { Text($0.title).tag($0) }
                    }
                    Toggle("Show message text", isOn: $settings.notificationText)
                } footer: {
                    Text("Message text adds the tab, host and message to banners. The badge counts conversations waiting for you.")
                }
                Section {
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
                if let watch = composition.watch {
                    let pairing = watch.status.pairing
                    Section {
                        LabeledContent("Apple Watch") { Text(pairing.label) }
                    } footer: {
                        VStack(alignment: .leading, spacing: 6) {
                            if pairing != .notPaired {
                                Text("Notifications go to the watch on your wrist while this iPhone is locked.")
                            }
                            Text(SettingsView.watchFooter(pairing))
                        }
                    }
                }
            }
            // The cards (`Color.groupedRow`), also in a sheet, whose own rows are a shade lighter.
            .listRowBackground(Color.groupedRow)
        }
        .scrollContentBackground(.hidden)
        .background(Color.canvas)
        .navigationTitle("Notifications")
        .navigationBarTitleDisplayMode(.inline)
        // Approvals and questions always notify: iOS is asked here, and again when a switch is turned on (it shows its
        // prompt once; after that the answer is the Settings app's).
        .task { await checkPermission() }
        .onChange(of: [settings.notifyNeedsYou, settings.notifyFinished, settings.notifyFailed]) { old, new in
            if zip(old, new).contains(where: { !$0 && $1 }) { Task { await checkPermission() } }
        }
    }

    private func checkPermission() async {
        guard let alerts = composition.alerts else { return }
        allowed = await alerts.ensureAuthorized()
    }
}
