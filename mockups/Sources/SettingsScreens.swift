import SwiftUI

// Settings, as the app's (`SettingsView`, `SettingsScreens`, `AppearanceSettingsViews`, `NotificationSettingsView`), in its
// sheet: what is changed often on the first screen, the rest behind four rows.

/// A Settings screen in the app's sheet over Spaces.
struct SettingsSheet<Content: View>: View {
    /// A pushed screen's title; nil: Settings itself.
    var title: String? = nil
    @ViewBuilder var content: Content
    var body: some View {
        SpacesRootScreen().sheet(isPresented: .constant(true)) {
            NavigationStack {
                Form { Group { content }.listRowBackground(Color.groupedRow) }
                    .scrollContentBackground(.hidden)
                    .background(Color.canvas)
                    .navigationTitle(title ?? "Settings")
                    .navigationBarTitleDisplayMode(title == nil ? .large : .inline)
                    .toolbar {
                        if title == nil {
                            ToolbarItem(placement: .confirmationAction) { Button("Done") {} }
                        } else {
                            ToolbarItem(placement: .topBarLeading) { Button {} label: { Image(systemName: "chevron.left") }.tint(.primary) }
                        }
                    }
            }
            .tint(.dispatchPink)
        }
    }
}

/// G1: Settings.
struct SettingsScreen: View {
    @Environment(\.colorScheme) private var scheme
    var body: some View {
        SettingsSheet {
            Section {
                Picker("Light or dark", selection: .constant(scheme == .dark ? 1 : 2)) { Text("System").tag(0); Text("Dark").tag(1); Text("Light").tag(2) }
                    .pickerStyle(.segmented).labelsHidden()
                row("Color scheme", "Dispatch")
                row("Terminal font", "Source Code Pro")
                VStack(alignment: .leading, spacing: 4) {
                    LabeledContent("Font size") { Text("12 pt").monospacedDigit() }
                    Slider(value: .constant(12), in: 8...24, step: 1) { Text("Terminal font size") } minimumValueLabel: {
                        Image(systemName: "textformat.size.smaller")
                    } maximumValueLabel: {
                        Image(systemName: "textformat.size.larger")
                    }
                }
            }
            Section {
                row("Appearance")
                row("Chat")
                row("Notifications", "Sound")
                row("Privacy & data")
            }
        }
    }
}

private func row(_ title: String, _ value: String? = nil) -> some View {
    NavigationLink { EmptyView() } label: {
        if let value { LabeledContent(title) { Text(value) } } else { Text(title) }
    }
}

/// G4: Appearance (`LooksSettingsView`).
struct AppearanceSettingsScreen: View {
    var body: some View {
        SettingsSheet(title: "Appearance") {
            Section("Text") {
                row("Chat font", "San Francisco")
                Picker("Line spacing", selection: .constant(1)) { Text("Tight").tag(0); Text("Normal").tag(1); Text("Relaxed").tag(2) }
                Picker("Improve terminal contrast", selection: .constant(0)) { Text("Light themes").tag(0); Text("Always").tag(1); Text("Never").tag(2) }
            }
            Section("Colors") {
                Picker("Color blindness", selection: .constant(0)) { Text("Off").tag(0) }
            }
            Section("Lists") {
                Toggle("Show git branches", isOn: .constant(false))
                Picker("Agent rows", selection: .constant(2)) { Text("2 lines").tag(2); Text("3 lines").tag(3) }
            }
        }
    }
}

/// G6: Chat (`ChatSettingsView`).
struct ChatSettingsScreen: View {
    var body: some View {
        SettingsSheet(title: "Chat") {
            Section {
                Picker("While the agent works", selection: .constant(0)) { Text("Queue").tag(0); Text("Steer").tag(1) }
                Picker("Open agents in", selection: .constant(0)) { Text("Chat").tag(0); Text("Terminal").tag(1) }
            }
            Section {
                Toggle("Show code keys in chat", isOn: .constant(false))
            } footer: { Text("A row for backticks and brackets above the on-screen keyboard.") }
            Section("Voice") {
                row("Dictation", "Apple")
                row("Voice", "Spoken Content")
            }
        }
    }
}

/// G7: Privacy & data (`PrivacySettingsView`).
struct PrivacySettingsScreen: View {
    var body: some View {
        SettingsSheet(title: "Privacy & data") {
            Section {
                Toggle("Ask before unsafe pastes", isOn: .constant(true))
                Toggle("Plain SSH programs can copy", isOn: .constant(false))
            } header: { Text("Clipboard") } footer: { Text("Unsafe pastes could run commands immediately.") }
            Section {
                Toggle("Keep history on this iPhone", isOn: .constant(true))
            } header: { Text("Chat") } footer: { Text("Keeps chats readable while a host is offline. Turning it off deletes it.") }
            Section {
                Toggle("Keep a chat log", isOn: .constant(false))
            } footer: {
                Text("Says when a message was sent, refused or retried and why, never what it said. It stays on this iPhone unless you share it.")
            }
            Section { DisclosureGroup("Safety overview") {} }
            Section {
                Button("Remove all data…", role: .destructive) {}
            } footer: { Text("Removes Dispatch’s data from this iPhone. Nothing changes on your hosts.") }
        }
    }
}

/// G2: Terminal font: Source Code Pro and the system's Menlo, then the bundled fonts, each with a sample line.
struct TerminalFontScreen: View {
    private let bundled = [("0xProto", "0xProto-Regular"), ("Cascadia Code", "CascadiaCode-Regular"), ("CommitMono", "CommitMono-Regular"),
                           ("Departure Mono", "DepartureMono-Regular"), ("Fira Code", "FiraCode-Regular"), ("Geist Mono", "GeistMono-Regular"),
                           ("Hasklig", "Hasklig-Regular")]
    var body: some View {
        SettingsSheet(title: "Terminal font") {
            Section {
                font("Source Code Pro", "SourceCodePro-Regular", on: true)
                font("Menlo", "Menlo-Regular", note: "system")
            }
            Section { ForEach(bundled, id: \.0) { font($0.0, $0.1) } } footer: { Text("Bundled with Dispatch.") }
        }
    }

    private func font(_ name: String, _ face: String, note: String? = nil, on: Bool = false) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(name).font(.body)
                    if let note { Text(note).font(.caption).foregroundStyle(.secondary) }
                }
                Text("$ cargo test --workspace 0O1lI {} <=>").font(.custom(face, size: 13)).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            if on { check }
        }
        .padding(.vertical, 2)
    }
}

@MainActor private var check: some View { Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(Color.dispatchPink) }

/// G3: Chat font: each choice with a sample bubble, then the size.
struct ChatFontScreen: View {
    var body: some View {
        SettingsSheet(title: "Chat font") {
            Section {
                font("San Francisco", "The system font, rounded.", .system(.callout, design: .rounded), on: true)
                font("Same as code", "Source Code Pro 16, as the terminal.", .custom("SourceCodePro-Regular", size: 15))
                font("Comic Sans", "For the brave.", .custom("ChalkboardSE-Regular", size: 16))
                font("Latin Modern Roman", "As set in TeX, Knuth's Computer Modern.", .custom("LMRoman10-Regular", size: 17))
                font("New York", "Apple's serif, as Books.", .system(.callout, design: .serif))
            } footer: { Text("Code and paths use the terminal font.") }
            Section {
                Picker("Text size", selection: .constant(1)) { Text("Smaller").tag(0); Text("Default").tag(1); Text("Larger").tag(2) }
                    .pickerStyle(.segmented)
            } footer: { Text("Relative to Dynamic Type.") }
        }
    }

    private func font(_ name: String, _ sample: String, _ face: Font, on: Bool = false) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 6) {
                Text(name).font(.body)
                Text(sample).font(face).padding(.horizontal, 12).padding(.vertical, 7)
                    .background(Color.bubbleAgent, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
            if on { check }
        }
        .padding(.vertical, 2)
    }
}

/// G5: Notifications.
struct NotificationsScreen: View {
    var body: some View {
        SettingsSheet(title: "Notifications") {
            Section {
                Toggle("Needs you", isOn: .constant(true))
                Toggle("Finished", isOn: .constant(true))
                Toggle("Failed or disconnected", isOn: .constant(true))
            } header: { Text("Notify when an agent") } footer: { Text("Approvals and questions always notify.") }
            Section {
                Picker("Sound", selection: .constant(0)) { Text("Default").tag(0); Text("Ship's bell").tag(1); Text("None").tag(2) }
                Toggle("Show message text", isOn: .constant(false))
            } footer: { Text("Message text adds the tab, host and message to banners. The badge counts conversations waiting for you.") }
            Section {
                Toggle("Background refresh", isOn: .constant(true))
            } footer: {
                Text("Connects to hosts with Chat on about every 15 minutes, as iOS allows. Hosts with a Secure Enclave key are skipped: they need Face ID.")
            }
            Section {
                LabeledContent("Apple Watch") { Text("Installed") }
            } footer: { Text("Notifications go to the watch on your wrist while this iPhone is locked.") }
        }
    }
}
