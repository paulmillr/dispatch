import DispatchCore
import DispatchWire
import Dictation
import MobileTransport
import XCTest
@testable import DispatchMobile

/// Settings: every switch's effect on the models.
@MainActor
final class SettingsTests: RecordedCase {
    private func defaults() -> UserDefaults {
        let name = "settings-\(UUID().uuidString)"
        addTeardownBlock { try await AppReplay.retire { UserDefaults.standard.removePersistentDomain(forName: name) } }
        return UserDefaults(suiteName: name)!
    }

    func testHistoryOrdersChoicesAndErasesAfterPendingWrites() async throws {
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let history = SafetyHistory(file: root.appendingPathComponent("decisions.tsv"))
        history.changed(.refresh, from: false, to: false)
        history.record(.approval, .session, scope: "request", operation: "private command")
        history.changed(.refresh, from: false, to: true)
        let saved = try await history.snapshot()
        XCTAssertEqual(saved.number, 2)
        XCTAssertTrue(saved.lines.first?.contains("\tapproval\tsession\t") == true)
        XCTAssertTrue(saved.lines.last?.contains("\trefresh\tenabled\t") == true)
        XCTAssertFalse(saved.lines.joined().contains("private command"))
        history.record(.host, .removed, scope: "fictional")
        history.erase()
        let cleared = try await history.snapshot()
        XCTAssertEqual(cleared.number, 0)
        XCTAssertFalse(history.missed)
    }

    func testAppearanceIsTheSharedStringKey() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.appearance, .dark, "dark by default, as the app is")
        settings.appearance = .light
        XCTAssertEqual(store.string(forKey: "appearance"), "light")
        settings.appearance = .system
        XCTAssertEqual(store.string(forKey: "appearance"), "system")
        XCTAssertEqual(MobileSettings(defaults: store).appearance, .system)
        XCTAssertEqual(MobileSettings.Appearance.allCases.map(\.rawValue), ["system", "dark", "light"])
    }

    func testUnsafePasteApprovalDefaultsOffAndPersistsOptIn() {
        let store = defaults()
        let saved = MobileSettings(defaults: store)
        XCTAssertFalse(saved.autoApproveUnsafePastes)
        XCTAssertFalse(saved.allowProgramClipboard)
        saved.allowProgramClipboard = true
        XCTAssertTrue(MobileSettings(defaults: store).allowProgramClipboard)
        saved.autoApproveUnsafePastes = true
        XCTAssertTrue(MobileSettings.autoApprovesUnsafePastes(store))
        XCTAssertTrue(MobileSettings(defaults: store).autoApproveUnsafePastes)
    }

    func testSendWhileWorkingQueuesUntilSteerIsChosen() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.chatSendWhileWorking, .queue, "send queues while the agent works, as before")
        settings.chatSendWhileWorking = .steer
        XCTAssertEqual(store.string(forKey: MobileSettings.chatSendWhileWorkingKey), "steer", "the key the composer reads")
        XCTAssertEqual(MobileSettings(defaults: store).chatSendWhileWorking, .steer)
        XCTAssertEqual(CodeComposer.sendOptions(queues: true, steers: true), [.sendNow, .queue],
                       "the long press offers both ways, Send now first")
    }

    func testAgentStartKeepsTheSavedChoice() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        defer { TabSegment.agentStart = .chat }
        XCTAssertEqual(settings.chatAgentStart, .chat)
        settings.chatAgentStart = .terminal
        XCTAssertEqual(TabSegment.agentStart, .terminal, "agent tabs now open on their terminal")
        TabSegment.agentStart = .chat
        let reopened = MobileSettings(defaults: store)
        XCTAssertEqual(reopened.chatAgentStart, .terminal)
        XCTAssertEqual(TabSegment.agentStart, .terminal, "a launch applies the saved choice")
    }

    func testDictationDefaultsToAppleAndRemembersWhisper() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.dictationEngine, .apple)
        XCTAssertEqual(settings.whisperModel, .small)
        settings.dictationEngine = .whisper
        settings.whisperModel = .turbo
        XCTAssertEqual(MobileSettings.dictation(store).engine, .whisper, "what the composer's mic reads")
        XCTAssertEqual(MobileSettings.dictation(store).model, .turbo)
        XCTAssertEqual(MobileSettings(defaults: store).dictationEngine, .whisper)
        store.set("unknown", forKey: MobileSettings.dictationEngineKey)
        store.set("unknown", forKey: MobileSettings.whisperModelKey)
        XCTAssertEqual(MobileSettings(defaults: store).dictationEngine, .apple)
        XCTAssertEqual(MobileSettings(defaults: store).whisperModel, .small)
    }

    func testTerminalFontSizeIsTheTerminalsDefault() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.terminalFontSize, TerminalController.defaultFontSize, "the device class's default")
        settings.terminalFontSize = 15
        XCTAssertEqual(store.double(forKey: TerminalController.fontSizeKey), 15, "the key pinch zoom writes and terminals read")
        XCTAssertEqual(MobileSettings(defaults: store).terminalFontSize, 15)
        XCTAssertEqual(MobileSettings.fontSizeRange.lowerBound, TerminalConfiguration.fontSizes.lowerBound.rounded(.up))
        XCTAssertEqual(MobileSettings.fontSizeRange.upperBound, TerminalConfiguration.fontSizes.upperBound.rounded(.down))
    }

    /// A pinch writes the size behind Settings' back, in half points up to 28: the slider shows that size, and
    /// sliding back to the size it showed before the pinch is saved.
    func testTheFontSizeFollowsAPinchAndASlideAlwaysSaves() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.terminalFontSize, TerminalController.defaultFontSize)
        store.set(13.5, forKey: TerminalController.fontSizeKey)
        XCTAssertEqual(settings.terminalFontSize, 13.5)
        XCTAssertTrue(MobileSettings.fontSizeRange.contains(13.5))
        XCTAssertEqual(MobileSettings.fontSizeLabel(13.5), "13.5 pt")
        XCTAssertEqual(MobileSettings.fontSizeLabel(12), "12 pt")
        settings.terminalFontSize = 12
        XCTAssertEqual(store.double(forKey: TerminalController.fontSizeKey), 12, "The slide replaced the pinch's size")
    }

    /// When the followed multiplexer changes, the old one's spaces leave and Spaces detects where New space goes again.
    func testAFollowedSwitchReplacesTheSpaces() async throws {
        let studio = ResilienceFixture.host("studio")
        let driver = ScriptedHostSessionDriver { host in
            [.event(.following("tmux"))] + Array(ScriptedHostSessionDriver.connects(host).dropLast())
                + [.sleep(.milliseconds(100)), .event(.following("herdr")), .hold]
        }
        let hosts = ResilienceFixture.sessions([studio], driver: try await TestSupport.linked(driver, hosts: [studio]))
        let app = ResilienceFixture.composition(hosts)
        let session = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually { session.link == .connected && !(app.tabs.workspace(studio.id)?.spaces.isEmpty ?? true) }
        try await TestSupport.eventually { session.following == "herdr" }
        XCTAssertNil(session.topology, "tmux's snapshot is not this host's spaces any more")
        XCTAssertEqual(app.tabs.workspace(studio.id)?.spaces.count, 0)
        XCTAssertEqual(MobileComposition.input(session).multiplexer, "herdr")
    }

    /// Remove all data: hosts, Keychain secrets, trusted host keys, markers, the cache, drafts, the outbox, the
    /// remembered models (`ChatModelMemory`) and Spaces' per-host values (`spaces.json` and older UserDefaults keys);
    /// appearance and the font size stay.
    /// The Apple Watch row says what WatchConnectivity says: no watch, a watch without the app, the app installed.
    func testTheAppleWatchRowFollowsTheSession() {
        let app = ResilienceFixture.composition(ResilienceFixture.sessions([], active: false))
        XCTAssertNil(app.watch, "hidden without a bridge (no WatchConnectivity)")
        let session = ScriptedWatchSession()
        let bridge = WatchBridge(composition: app, session: session, backgroundTask: { _ in {} })
        XCTAssertEqual(bridge.status.pairing.label, "Not paired")
        session.isPaired = true
        bridge.watchStateChanged()
        XCTAssertEqual(bridge.status.pairing.label, "Not installed")
        XCTAssertTrue(SettingsView.watchFooter(bridge.status.pairing).contains("Install Dispatch from the Watch app"))
        session.isWatchAppInstalled = true
        bridge.watchStateChanged()
        XCTAssertEqual(bridge.status.pairing.label, "Installed")
    }

    func testRemoveAllData() async throws {
        let vault = MemoryVault()
        let known = KnownHostStore(url: nil)
        let studio = ResilienceFixture.host("studio")
        let loginsFile = FileManager.default.temporaryDirectory.appendingPathComponent("key-logins-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: loginsFile) }
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [studio]),
                                                 keys: KeyStore(url: nil, vault: vault, keyProtection: .none, secureEnclaveAvailable: false),
                                                 knownHosts: known, driver: MobileHostSessionDriver(),
                                                 keyLogins: KeyLogins(url: loginsFile), active: false))
        try hosts.keys.setPassword("secret", for: studio.id)
        hosts.keyLogins.answered(host: studio.address, port: studio.port, user: studio.user, key: "SHA256:phone", login: .loggedIn)
        XCTAssertTrue(FileManager.default.fileExists(atPath: loginsFile.path))
        _ = try await hosts.keys.generateED25519(label: "phone")
        known.trust(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: Data([1]), fingerprint: SSHKeyEncoding.fingerprint(Data([1])))
        known.trust(host: "elsewhere", port: 2222, algorithm: "ssh-ed25519", key: Data([2]), fingerprint: SSHKeyEncoding.fingerprint(Data([2])))
        let cache = HostCache()
        cache.replace(ResilienceFixture.entry(), for: studio.id)
        let markers = ChatMarkers(store: ChatMarkerMemoryStore())
        markers.markSeen(host: studio.id, conversation: "c", through: 5)
        markers.setMuted(true, host: studio.id, node: "n")
        let outbox = ChatOutbox(store: ChatOutboxMemoryStore())
        let drafts = ChatDraftRepository(store: ChatDraftMemoryStore())
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("remove-all-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: folder) } }
        let spacesFile = folder.appendingPathComponent("spaces.json")
        let modelsStore = try SQLiteKeyValueStore.inMemory(disposable: true)
        func storedModels() throws -> Data? { try modelsStore.load(namespace: LocalStores.Namespace.chatModels, key: "document") }
        let memory = ChatModelMemory(store: modelsStore)
        memory.remember(agent: "claude")
        let defaults = UserDefaults(suiteName: "remove-all-\(UUID().uuidString)")!
        defaults.set("light", forKey: "appearance")
        defaults.set(["stale"], forKey: "tabs.collapsed")
        let tabs = MobileTabs(activity: TabActivityStore(), defaults: defaults, deviceState: SpacesDeviceState(url: spacesFile))
        let app = ResilienceFixture.composition(hosts, cache: cache, markers: markers, outbox: outbox, drafts: drafts,
                                                settings: MobileSettings(defaults: defaults), modelMemory: memory, tabs: tabs)
        tabs.visited(SpaceRef(host: studio.id, key: "tmux:studio:work"))
        defaults.set(["stale"], forKey: "tabs.collapsed")  // as an older build left it
        XCTAssertNotNil(try storedModels())
        XCTAssertTrue(FileManager.default.fileExists(atPath: spacesFile.path))
        _ = outbox.add(ChatOutboxItem(id: UUID(), key: ChatConversationKey(host: studio.id, node: "n"), conversation: "c",
                                      text: "later", created: Date(), state: .waiting))
        app.settings.backgroundRefresh = true
        XCTAssertFalse(vault.accounts.isEmpty)

        app.removeAllData()
        XCTAssertTrue(hosts.store.hosts.isEmpty)
        XCTAssertTrue(hosts.sessions.isEmpty)
        XCTAssertTrue(hosts.keys.keys.isEmpty)
        XCTAssertTrue(vault.accounts.isEmpty, "every Keychain secret")
        XCTAssertTrue(known.entries.isEmpty, "every trusted host key, also of hosts no longer saved")
        XCTAssertFalse(FileManager.default.fileExists(atPath: loginsFile.path), "key-logins.json")
        XCTAssertNil(cache.entry(studio.id))
        XCTAssertEqual(markers.document, ChatMarkers.Document())
        XCTAssertTrue(outbox.items.isEmpty)
        XCTAssertTrue(drafts.buckets.isEmpty)
        XCTAssertTrue(app.tabs.workspaces.isEmpty)
        XCTAssertFalse(app.settings.backgroundRefresh)
        XCTAssertNil(try storedModels(), "the model menus")
        XCTAssertNil(memory.lastAgent)
        XCTAssertFalse(FileManager.default.fileExists(atPath: spacesFile.path), "spaces.json")
        XCTAssertNil(tabs.recent)
        XCTAssertNil(defaults.object(forKey: "tabs.collapsed"), "an older build's per-host keys")
        XCTAssertEqual(defaults.string(forKey: "appearance"), "light", "appearance stays")
    }

    /// Remove all data except SSH keys: the same removal, but the keys, their private halves and passphrases stay;
    /// host passwords go with the hosts.
    func testRemoveAllDataExceptSSHKeys() async throws {
        let vault = MemoryVault()
        let known = KnownHostStore(url: nil)
        let studio = ResilienceFixture.host("studio")
        let loginsFile = FileManager.default.temporaryDirectory.appendingPathComponent("key-logins-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: loginsFile) }
        let hosts = TestSupport.owned(HostSessions(store: HostStore(url: nil, hosts: [studio]),
                                                 keys: KeyStore(url: nil, vault: vault, keyProtection: .none, secureEnclaveAvailable: false),
                                                 knownHosts: known, driver: MobileHostSessionDriver(),
                                                 keyLogins: KeyLogins(url: loginsFile), active: false))
        try hosts.keys.setPassword("secret", for: studio.id)
        hosts.keyLogins.answered(host: studio.address, port: studio.port, user: studio.user, key: "SHA256:phone", login: .loggedIn)
        XCTAssertTrue(FileManager.default.fileExists(atPath: loginsFile.path))
        let key = try await hosts.keys.generateED25519(label: "phone")
        try vault.set(Data("words".utf8), for: KeyStore.passphraseAccount(key.id), protection: .none)
        try vault.set(Data("orphan".utf8), for: KeyStore.privateAccount(UUID()), protection: .none)
        // A move out of Face ID cut short: the copy can be the key's only one, so it stays.
        try vault.set(Data("copy".utf8), for: KeyStore.movingPrefix + KeyStore.privateAccount(key.id), protection: .none)
        known.trust(host: "studio.local", port: 22, algorithm: "ssh-ed25519", key: Data([1]), fingerprint: SSHKeyEncoding.fingerprint(Data([1])))
        let app = ResilienceFixture.composition(hosts)

        app.removeAllData(keepingKeys: true)
        XCTAssertTrue(hosts.store.hosts.isEmpty)
        XCTAssertTrue(known.entries.isEmpty)
        XCTAssertEqual(hosts.keys.keys.map(\.id), [key.id], "the key stays")
        XCTAssertEqual(vault.accounts, [KeyStore.privateAccount(key.id), KeyStore.passphraseAccount(key.id),
                                        KeyStore.movingPrefix + KeyStore.privateAccount(key.id)],
                       "only the kept key's secrets: the host password and a secret of no key go")
        XCTAssertNotNil(try vault.secret(for: KeyStore.privateAccount(key.id), reason: ""))
    }
}

extension SettingsTests {
    func testDictationRemembersParakeet() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        settings.dictationEngine = .parakeet
        XCTAssertEqual(MobileSettings.dictation(store).engine, .parakeet, "what the composer's mic reads")
        XCTAssertEqual(MobileSettings(defaults: store).dictationEngine, .parakeet)
        XCTAssertEqual(MobileSettings(defaults: store).dictationEngine.label(whisper: .small), "Parakeet")
    }
}

/// The Settings app's Dispatch page (`Mobile/App/Settings.bundle`).
extension SettingsTests {
    /// Every row is a key the models read, with their values, titles and default: the page shows what the app does.
    func testSettingsAppPageMatchesTheModels() throws {
        let url = try XCTUnwrap(Bundle.main.url(forResource: "Settings", withExtension: "bundle")).appendingPathComponent("Root.plist")
        let page = try XCTUnwrap(PropertyListSerialization.propertyList(from: Data(contentsOf: url), format: nil) as? [String: Any])
        let rows = try XCTUnwrap(page["PreferenceSpecifiers"] as? [[String: Any]]).filter { $0["Key"] != nil }
        let fresh = MobileSettings(defaults: defaults())
        typealias Choice = (values: [String], titles: [String], fallback: String)
        func choice<Value: CaseIterable & RawRepresentable<String>>(_ fallback: Value, _ title: (Value) -> String) -> Choice {
            (Value.allCases.map(\.rawValue), Value.allCases.map(title), fallback.rawValue)
        }
        let choices: [String: Choice] = [
            MobileSettings.appearanceKey: choice(fresh.appearance, \.title),
            MobileSettings.lineSpacingKey: choice(fresh.lineSpacing, \.title),
            MobileSettings.textContrastKey: choice(fresh.textContrast, \.title),
            MobileSettings.cursorKey: choice(fresh.cursor, \.title),
            MobileSettings.chatFontKey: choice(fresh.chatFont, \.rawValue),
            MobileSettings.chatTextSizeKey: choice(fresh.chatTextSize, \.title),
            MobileSettings.notificationSoundKey: choice(fresh.notificationSound, \.title),
            MobileSettings.colorVisionKey: choice(fresh.colorVision, \.title),
        ]
        let switches: [String: Bool] = [
            MobileSettings.ligaturesKey: fresh.ligatures,
            MobileSettings.boldIsBrightKey: fresh.boldIsBright,
            MobileSettings.cursorBlinkKey: fresh.cursorBlink,
            MobileSettings.notifyNeedsYouKey: fresh.notifyNeedsYou,
            MobileSettings.notifyFinishedKey: fresh.notifyFinished,
            MobileSettings.notifyFailedKey: fresh.notifyFailed,
            MobileSettings.notificationTextKey: fresh.notificationText,
            MobileSettings.autoApproveUnsafePastesKey: fresh.autoApproveUnsafePastes,
            MobileSettings.hostColorsKey: fresh.showHostColors,
        ]
        for row in rows {
            let key = try XCTUnwrap(row["Key"] as? String)
            switch row["Type"] as? String {
            case "PSMultiValueSpecifier":
                let expected = try XCTUnwrap(choices[key], "\(key) is no choice the models know")
                XCTAssertEqual(row["Values"] as? [String], expected.values, key)
                XCTAssertEqual(row["Titles"] as? [String], expected.titles, key)
                XCTAssertEqual(row["DefaultValue"] as? String, expected.fallback, key)
            case "PSToggleSwitchSpecifier":
                let expected = try XCTUnwrap(switches[key], "\(key) is no switch the models know")
                XCTAssertEqual(row["DefaultValue"] as? Bool, expected, key)
            default:
                XCTFail("\(key): unexpected row \(row["Type"] ?? "")")
            }
        }
        XCTAssertEqual(rows.compactMap { $0["Key"] as? String }.sorted(), (Array(choices.keys) + Array(switches.keys)).sorted())
    }

    /// What the page writes while the app is away reaches the models, and a terminal setting restyles the terminals.
    func testAChangeFromTheSettingsAppReachesTheModels() async throws {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        let changes = Count()
        settings.followOutsideChanges { changes.value += 1 }
        let restyles = Count()
        let observer = NotificationCenter.default.addObserver(forName: TerminalStyle.changed, object: store, queue: nil) { _ in
            MainActor.assumeIsolated { restyles.value += 1 }
        }
        defer { NotificationCenter.default.removeObserver(observer) }

        store.set("bar", forKey: MobileSettings.cursorKey)
        store.set(true, forKey: MobileSettings.notificationTextKey)
        try await TestSupport.eventually { settings.cursor == .bar && settings.notificationText }
        XCTAssertGreaterThan(restyles.value, 0, "the open terminals take the cursor")
        XCTAssertGreaterThan(changes.value, 0, "the notifications follow")

        // The model's own write is nothing new: only the outside one after it counts.
        let settled = changes.value
        settings.chatTextSize = .larger
        store.set("tight", forKey: MobileSettings.lineSpacingKey)
        try await TestSupport.eventually { settings.lineSpacing == .tight }
        XCTAssertEqual(changes.value, settled + 1)
        XCTAssertEqual(settings.chatTextSize, .larger)
        XCTAssertEqual(store.string(forKey: MobileSettings.chatTextSizeKey), "larger")
    }

    @MainActor private final class Count { var value = 0 }

    /// The old contrast switch is ignored and does not write a current setting.
    func testTheOldContrastSwitchDoesNotWriteTheNewKey() {
        let store = defaults()
        store.set(true, forKey: "terminal.contrast")
        XCTAssertEqual(MobileSettings(defaults: store).textContrast, .lightThemes)
        XCTAssertNil(store.string(forKey: MobileSettings.textContrastKey))
    }
}

/// Colorblind-friendly and Color-code hosts, as the Mac's.
extension SettingsTests {
    /// The terminal's scheme follows the vision on its own side; a scheme already made for it stays.
    func testColorblindModeConformsTheScheme() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.colorVision, .typical)
        XCTAssertEqual(settings.terminalScheme, TerminalConfiguration.defaultScheme)
        settings.colorVision = .redGreen
        XCTAssertEqual(settings.terminalScheme, "GitHub Dark Colorblind")
        XCTAssertEqual(store.string(forKey: MobileSettings.terminalSchemeKey), "GitHub Dark Colorblind", "saved, and the terminals restyle")
        settings.terminalScheme = "Modus Vivendi Deuteranopia"
        settings.colorVision = .blueYellow
        XCTAssertEqual(settings.terminalScheme, "Modus Vivendi Tritanopia")
        settings.colorVision = .typical
        XCTAssertEqual(settings.terminalScheme, TerminalConfiguration.defaultScheme, "leaving colorblind mode: Dispatch's")

        settings.terminalSchemeLight = "GitHub Light Default"
        settings.colorVision = .redGreen
        XCTAssertEqual(settings.terminalScheme, "GitHub Dark Colorblind")
        XCTAssertEqual(settings.terminalSchemeLight, "GitHub Light Colorblind", "each side its own")
        settings.terminalSchemeLight = "Modus Operandi Deuteranopia"
        settings.colorVision = .redGreen
        XCTAssertEqual(settings.terminalSchemeLight, "Modus Operandi Deuteranopia")
        XCTAssertEqual(MobileSettings(defaults: store).colorVision, .redGreen)
    }

    /// One scheme for both sides, from before the light one had its own, keeps drawing both until one is chosen; choosing
    /// a side's leaves the other as it was.
    func testEachSideHasItsScheme() {
        let fresh = MobileSettings(defaults: defaults())
        XCTAssertEqual([fresh.terminalScheme, fresh.terminalSchemeLight], ["dispatch-black", "dispatch-black"])

        let store = defaults()
        store.set("Nord", forKey: MobileSettings.terminalSchemeKey)
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual([settings.terminalScheme, settings.terminalSchemeLight], ["Nord", "Nord"])
        settings.terminalScheme = "Dracula"
        XCTAssertEqual(TerminalStyle(store, dark: true).scheme, "Dracula")
        XCTAssertEqual(TerminalStyle(store, dark: false).scheme, "Nord", "the light side keeps what it showed")
        settings.terminalSchemeLight = "Catppuccin Latte"
        XCTAssertEqual(TerminalStyle(store, dark: true).scheme, "Dracula")
        XCTAssertEqual(TerminalStyle(store, dark: false).scheme, "Catppuccin Latte")
        let read = MobileSettings(defaults: store)
        XCTAssertEqual([read.terminalScheme, read.terminalSchemeLight], ["Dracula", "Catppuccin Latte"])

        store.set("light", forKey: MobileAppearance.key)
        XCTAssertEqual(TerminalStyle(store).scheme, "Catppuccin Latte", "the side the app shows")
        store.set("dark", forKey: MobileAppearance.key)
        XCTAssertEqual(TerminalStyle(store).scheme, "Dracula")
    }

    /// Every scheme is on one side's list, where the app takes its colours; Dispatch is on both, and the chosen one stays.
    func testColorSchemeListsEachSide() {
        let all = TerminalSchemes.all()
        func files(dark: Bool, chosen: String = "dispatch-black", vision: ColorVision = .typical) -> Set<String> {
            Set(TerminalSchemeSettingsView.listed(all, dark: dark, chosen: chosen, vision: vision).map(\.file))
        }
        XCTAssertEqual(files(dark: true).intersection(files(dark: false)), ["dispatch-black"])
        XCTAssertEqual(files(dark: true).union(files(dark: false)), Set(TerminalSchemes.listed(all, for: .typical).map(\.file)))
        for dark in [true, false] {
            for file in files(dark: dark).subtracting(TerminalSchemes.own) {
                XCTAssertEqual(SchemeColors.current(file: file)?.dark, dark, file)
            }
        }
        XCTAssertTrue(files(dark: false, chosen: "Nord").contains("Nord"), "chosen when there was one scheme for both")
        XCTAssertEqual(files(dark: false, chosen: "GitHub Light Colorblind", vision: .redGreen), ["GitHub Light Colorblind", "Modus Operandi Deuteranopia"])
    }

    /// Color scheme lists only the vision's schemes, and typical vision none of them.
    func testColorSchemeListsTheVisionsSchemes() {
        let all = TerminalSchemes.all()
        let made = Set(ColorVision.bundledSchemes.values.flatMap { $0.light + $0.dark })
        XCTAssertEqual(made.count, 6)
        XCTAssertEqual(Set(all.map(\.file)).intersection(made), made, "every one is bundled")
        let typical = TerminalSchemes.listed(all, for: .typical)
        XCTAssertEqual(typical.count, all.count - made.count)
        XCTAssertEqual(typical.first?.file, TerminalConfiguration.defaultScheme)
        XCTAssertEqual(Set(TerminalSchemes.listed(all, for: .redGreen).map(\.file)),
                       ["GitHub Light Colorblind", "Modus Operandi Deuteranopia", "GitHub Dark Colorblind", "Modus Vivendi Deuteranopia"])
        XCTAssertEqual(Set(TerminalSchemes.listed(all, for: .blueYellow).map(\.file)), ["Modus Operandi Tritanopia", "Modus Vivendi Tritanopia"])
    }

    /// Hosts are drawn from the store the settings feed: the vision's colours, or gray with Color-code hosts off.
    func testHostColorsFollowTheSettings() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        let colors = HostColorStore()
        colors.enabled = false
        settings.hostColors = colors
        XCTAssertTrue(colors.enabled, "taken at once")
        XCTAssertEqual(colors.vision, .typical)
        settings.colorVision = .blueYellow
        XCTAssertEqual(colors.vision, .blueYellow)
        settings.showHostColors = false
        XCTAssertFalse(colors.enabled)
        XCTAssertFalse(store.bool(forKey: MobileSettings.hostColorsKey))
        XCTAssertFalse(MobileSettings(defaults: store).showHostColors)
        XCTAssertTrue(MobileSettings(defaults: defaults()).showHostColors, "on by default")
    }

    /// Added and removed are the catalog's green and red, and in colorblind mode the vision's schemes' own, per side.
    func testChangeColorsFollowTheVision() {
        func hex(_ color: UIColor, _ vision: ColorVision, _ style: UIUserInterfaceStyle) -> String {
            var (r, g, b, a) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
            color.resolvedColor(with: UITraitCollection { $0.userInterfaceStyle = style; $0[ColorVisionTrait.self] = vision })
                .getRed(&r, green: &g, blue: &b, alpha: &a)
            return String(format: "%02x%02x%02x", Int((r * 255).rounded()), Int((g * 255).rounded()), Int((b * 255).rounded()))
        }
        for style in [UIUserInterfaceStyle.light, .dark] {
            let traits = UITraitCollection(userInterfaceStyle: style)
            XCTAssertEqual(hex(CodePalette.added, .typical, style), hex(UIColor.dispatch("Added").resolvedColor(with: traits), .typical, style))
            XCTAssertEqual(hex(CodePalette.removed, .typical, style), hex(UIColor.dispatch("Destructive").resolvedColor(with: traits), .typical, style))
        }
        XCTAssertEqual(hex(CodePalette.added, .redGreen, .dark), "58a6ff", "GitHub Dark Colorblind's blue")
        XCTAssertEqual(hex(CodePalette.removed, .redGreen, .dark), "ec8e2c", "and its orange")
        XCTAssertEqual(hex(CodePalette.added, .redGreen, .light), "0550ae")
        XCTAssertEqual(hex(CodePalette.removed, .redGreen, .light), "b35900")
        XCTAssertEqual(hex(CodePalette.added, .blueYellow, .dark), "44bc44", "Modus Vivendi Tritanopia's green")
        XCTAssertEqual(hex(CodePalette.removed, .blueYellow, .light), "a60000")
    }
}


extension SettingsTests {
    private func realLaunches(since start: Int) -> [Api.SshOpenParams] {
        AppHelper.asked.withLock { asks in asks.dropFirst(start).compactMap {
            if case .ssh(.open(let params)) = $0.command { return params }; return nil
        } }
    }

    /// Real external panes replace upstream's three scripted tabs; every actual window is still listed.
    func testChatOffReducesTheGrantAndShowsTerminalsOnly() async throws {
        let owner = try await TestSupport.open()
        let claude = try await TestSupport.claude("Say fixture-ready", route: owner.route, mux: .tmux)
        var quiet = ResilienceFixture.host("quiet", chat: false)
        quiet.multiplexer = .tmux
        let first = AppHelper.asked.withLock { $0.count }
        let hosts = try await TestSupport.fixtureSessions([quiet], active: true)
        let app = ResilienceFixture.composition(hosts)
        let host = try XCTUnwrap(hosts.session(quiet.id))
        try await TestSupport.eventually { host.link == .connected && host.topologyIsLive }
        let launch = try XCTUnwrap(realLaunches(since: first).first)
        let capabilities = Set(try XCTUnwrap(launch.permission?.capabilities))
        XCTAssertFalse(capabilities.contains("hooks.configure"))
        XCTAssertFalse(capabilities.contains { $0.hasPrefix("agent.") })
        XCTAssertTrue(capabilities.isSuperset(of: ["tmux.pane", "herdr.terminal", "file.read", "stats.ping", "host.identity"]))
        XCTAssertEqual(capabilities, Set(HelperGrant.chatOffCapabilities))
        let workspace = try XCTUnwrap(app.tabs.workspace(quiet.id))
        let topology = try XCTUnwrap(host.topology)
        XCTAssertEqual(workspace.tabs.count, topology.order.filter { $0.kind == .window && !$0.detached }.count, "Every real tab still listed")
        XCTAssertTrue(workspace.tabs.allSatisfy { $0.agentPane == nil }, "No agents: terminals only")
        XCTAssertTrue(app.conversations.conversations.isEmpty)
        // Upstream's scripted pane bypassed discovery. The real helper cannot identify agents without
        // agent.inspect or hooks.configure (upstream helper/core/src/helper.rs, add_harness).
        XCTAssertTrue(topology.panes.values.allSatisfy { $0.agent == nil }, "The reduced grant withholds agent metadata")
        let running = try await MobileParts.chats(owner.route)
        XCTAssertTrue(running.contains { $0.chat == claude.chat && $0.terminal == claude.terminal }, "Claude keeps running")
    }

    func testTheChatSwitchOnALiveConnection() async throws {
        var studio = ResilienceFixture.host("studio")
        studio.multiplexer = .tmux
        let first = AppHelper.asked.withLock { $0.count }
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        let app = ResilienceFixture.composition(hosts)
        let host = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually { host.link == .connected && host.topologyIsLive }
        let route = try XCTUnwrap(host.route)
        _ = try await TestSupport.claude("Say fixture-ready", route: route, mux: .tmux)
        try await TestSupport.eventually { !app.conversations.conversations.isEmpty }
        var record = try XCTUnwrap(hosts.store.record(studio.id))
        record.chat = false
        let before = AppHelper.asked.withLock { $0.count }
        hosts.update(record)
        func reduced() -> [String]? {
            AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> [String]? in
                if case .permission(.set(let grant)) = ask.command, ask.route == route { return grant.capabilities }; return nil
            }.first }
        }
        // The conversation list updates optimistically; grantChanged sends the reduction in its own task.
        try await TestSupport.eventually {
            host.link == .connected && app.conversations.conversations.isEmpty && reduced() != nil
        }
        XCTAssertEqual(reduced(), HelperGrant.chatOffCapabilities.sorted())
        XCTAssertEqual(realLaunches(since: first).count, 1, "No reconnect")
        XCTAssertEqual(host.route, route, "The live connection remains")
        XCTAssertTrue(app.conversations.conversations.isEmpty, "The host's agents are terminals only at once")
        XCTAssertEqual(hosts.store.record(studio.id)?.chat, false, "Saved")
        record.chat = true
        hosts.update(record)
        await host.grantChange?.value
        try await TestSupport.eventually { !app.conversations.conversations.isEmpty }
        let restored = AppHelper.asked.withLock { asks in asks.dropFirst(before).compactMap { ask -> [String]? in
            if case .permission(.set(let grant)) = ask.command, ask.route == route { return grant.capabilities }
            return nil
        }.last }
        XCTAssertEqual(restored, HelperGrant.capabilities(chat: true).sorted())
        XCTAssertEqual(host.route, route)
        XCTAssertEqual(realLaunches(since: first).count, 1, "The original login authorized Chat")
    }

    func testTheMultiplexerPreferenceIsFollowedWithoutReconnecting() async throws {
        try await TestSupport.ask("herdr-fixture", text: "start")
        addTeardownBlock { try await TestSupport.ask("herdr-fixture", text: "stop") }
        var studio = ResilienceFixture.host("studio")
        studio.multiplexer = .tmux
        let first = AppHelper.asked.withLock { $0.count }
        let hosts = try await TestSupport.fixtureSessions([studio], active: true)
        _ = ResilienceFixture.composition(hosts)
        let host = try XCTUnwrap(hosts.session(studio.id))
        try await TestSupport.eventually { host.link == .connected && host.following == "tmux" }
        let route = try XCTUnwrap(host.route)
        var record = try XCTUnwrap(hosts.store.record(studio.id))
        record.multiplexer = .herdr
        hosts.update(record)
        try await TestSupport.eventually { host.following == "herdr" && host.topologyIsLive }
        XCTAssertEqual(realLaunches(since: first).count, 1)
        XCTAssertEqual(host.route, route)
        record.name = "studio 2"
        hosts.update(record)
        record.multiplexer = .automatic
        hosts.update(record)
        try await TestSupport.eventually { host.host.multiplexer == .automatic && host.topologyIsLive }
        XCTAssertEqual(realLaunches(since: first).count, 1, "Preferences use the existing connection")
        XCTAssertEqual(host.route, route)
    }
}
