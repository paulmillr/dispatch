import DispatchCore
import AVFoundation
import SwiftUI
import UIKit
import XCTest
@testable import DispatchMobile

/// Settings' look (G1 to G3): the terminal's font, scheme, contrast, cursor and bold colours reaching the terminals,
/// chat's font and size, and the screens that set them.
@MainActor
final class SettingsStyleTests: RecordedCase {
    private func defaults() -> UserDefaults {
        let name = "settings-style-\(UUID().uuidString)"
        addTeardownBlock { try await AppReplay.retire { UserDefaults.standard.removePersistentDomain(forName: name) } }
        return UserDefaults(suiteName: name)!
    }

    // MARK: Persistence

    func testDefaultsAreTheMockupsAndTheMacs() {
        let settings = MobileSettings(defaults: defaults())
        XCTAssertEqual(settings.terminalFont, "Source Code Pro")
        XCTAssertEqual(settings.terminalScheme, "dispatch-black")
        XCTAssertEqual(settings.textContrast, .lightThemes, "light schemes only, as the Mac's")
        XCTAssertFalse(settings.boldIsBright)
        XCTAssertEqual(settings.cursor, .block)
        XCTAssertTrue(settings.cursorBlink)
        XCTAssertEqual(settings.lineSpacing, .normal, "the font's own lines, as the Mac's")
        XCTAssertEqual(settings.chatFont, .system)
        XCTAssertEqual(settings.chatTextSize, .standard)
        XCTAssertTrue(settings.notifyNeedsYou && settings.notifyFinished && settings.notifyFailed)
        XCTAssertEqual(settings.notificationSound, .standard)
        XCTAssertFalse(settings.notificationText)
        XCTAssertTrue(settings.alertPolicy.badge, "the badge always counts who waits")
        XCTAssertEqual(settings.notificationSummary, "Sound", "G1's Notifications row")
    }

    func testEveryChoiceIsSavedAndReadBack() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        settings.terminalFont = "Fira Code"
        settings.terminalScheme = "Nord"
        settings.textContrast = .always
        settings.boldIsBright = true
        settings.cursor = .underline
        settings.cursorBlink = false
        settings.lineSpacing = .relaxed
        settings.chatFont = .comicSans
        settings.chatTextSize = .larger
        settings.notifyNeedsYou = false
        settings.notifyFinished = false
        settings.notifyFailed = false
        settings.notificationSound = .shipsBell
        settings.notificationText = false
        XCTAssertEqual(store.string(forKey: "chat.font"), "Comic Sans", "the Mac's names")

        let read = MobileSettings(defaults: store)
        XCTAssertEqual(read.terminalFont, "Fira Code")
        XCTAssertEqual(read.terminalScheme, "Nord")
        XCTAssertEqual(read.textContrast, .always)
        XCTAssertTrue(read.boldIsBright)
        XCTAssertEqual(read.cursor, .underline)
        XCTAssertFalse(read.cursorBlink)
        XCTAssertEqual(read.lineSpacing, .relaxed)
        XCTAssertEqual(store.string(forKey: "text.lineSpacing"), "relaxed", "the Mac's names")
        XCTAssertEqual(read.chatFont, .comicSans)
        XCTAssertEqual(read.chatTextSize, .larger)
        XCTAssertFalse(read.notifyNeedsYou || read.notifyFinished || read.notifyFailed || read.notificationText)
        XCTAssertEqual(read.notificationSound, .shipsBell)
        XCTAssertEqual(read.notificationSummary, "Ship's bell")
        XCTAssertEqual(read.alertPolicy, AgentAlerts.Policy(needsYou: false, finished: false, failed: false, sound: .shipsBell,
                                                             text: false, badge: true))
        read.notificationSound = .none
        XCTAssertEqual(read.notificationSummary, "Badge", "the badge alone")
    }

    /// Settings › Chat › Voice: Spoken Content's voice by default and when the chosen voice is gone, else the chosen
    /// one, read by the speakers each time they speak.
    func testReadAloudVoice() throws {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.speechVoice, "")
        XCTAssertEqual(SpeechVoice.label(settings.speechVoice), "Spoken Content")
        let spoken = SpeechVoice.utterance("The build is green.", defaults: store)
        XCTAssertTrue(spoken.prefersAssistiveTechnologySettings, "the Settings app's voice, speed and pitch")
        XCTAssertNil(spoken.voice)

        settings.speechVoice = "com.example.voice.gone"
        XCTAssertEqual(MobileSettings(defaults: store).speechVoice, "com.example.voice.gone")
        XCTAssertTrue(SpeechVoice.utterance("The build is green.", defaults: store).prefersAssistiveTechnologySettings,
                      "a voice since deleted falls back to Spoken Content's")
        XCTAssertEqual(SpeechVoice.label(settings.speechVoice), "Spoken Content")

        let voice = try XCTUnwrap(AVSpeechSynthesisVoice.speechVoices().first, "the simulator has voices")
        settings.speechVoice = voice.identifier
        let chosen = SpeechVoice.utterance("The build is green.", defaults: store)
        XCTAssertEqual(chosen.voice?.identifier, voice.identifier)
        XCTAssertFalse(chosen.prefersAssistiveTechnologySettings, "else Spoken Content's voice would win")
        XCTAssertTrue(SpeechVoice.offered(current: voice.identifier).contains { $0.identifier == voice.identifier },
                      "the voice in use is listed whatever its language")
        XCTAssertEqual(SpeechVoice.label(voice.identifier), SpeechVoice.title(voice))
    }

    /// A font, scheme or value no longer offered falls back without losing the rest.
    func testUnknownStoredValuesFallBack() {
        let store = defaults()
        store.set("Comic Mono", forKey: MobileSettings.terminalFontKey)
        store.set("no-such-scheme", forKey: MobileSettings.terminalSchemeKey)
        store.set("../ghostty/dispatch", forKey: MobileSettings.terminalSchemeKey)
        store.set("blinking", forKey: MobileSettings.cursorKey)
        store.set("airy", forKey: MobileSettings.lineSpacingKey)
        store.set("Papyrus", forKey: MobileSettings.chatFontKey)
        store.set(true, forKey: MobileSettings.boldIsBrightKey)
        let settings = MobileSettings(defaults: store)
        XCTAssertEqual(settings.terminalFont, "Source Code Pro")
        XCTAssertEqual(settings.terminalScheme, "dispatch-black", "only a bundled scheme's file name, never a path")
        XCTAssertEqual(settings.textContrast, .lightThemes)
        XCTAssertEqual(settings.cursor, .block)
        XCTAssertEqual(settings.lineSpacing, .normal)
        XCTAssertEqual(settings.chatFont, .system)
        XCTAssertTrue(settings.boldIsBright, "the rest stays")
    }

    /// Removed settings are ignored without overriding the current choice.
    func testTheOldContrastSwitchIsIgnored() {
        for (stored, expected) in [(true, TextContrast.lightThemes), (false, .lightThemes)] {
            let store = defaults()
            store.set(stored, forKey: "terminal.contrast")
            XCTAssertEqual(MobileSettings(defaults: store).textContrast, expected)
        }
    }

    // MARK: Terminal

    func testTheStyleReachesTheConfiguration() throws {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        settings.terminalFont = "Fira Code"
        settings.terminalScheme = "Nord"
        settings.textContrast = .always
        settings.boldIsBright = true
        settings.cursor = .bar
        settings.cursorBlink = false
        settings.lineSpacing = .tight
        store.set(15.5, forKey: TerminalController.fontSizeKey)
        let configuration = TerminalController.storedConfiguration(store)
        XCTAssertEqual(configuration.fontSize, 15.5)
        XCTAssertEqual(configuration.fontFamily, "Fira Code")
        XCTAssertTrue(configuration.boldIsBright)
        let text = configuration.text
        // Fira Code draws at Source Code Pro's apparent size: smaller than the 15.5 points Settings shows.
        let drawn = TerminalFontScale.size(15.5, family: "Fira Code")
        XCTAssertLessThan(drawn, 15)
        XCTAssertTrue(text.contains("font-size = \(drawn)"), text)
        XCTAssertTrue(TerminalStyle().applied(to: TerminalConfiguration()).text.contains("font-size = 12.0"), "the default, Source Code Pro, unscaled")
        XCTAssertTrue(text.contains("font-family = Fira Code"))
        XCTAssertTrue(text.contains("cursor-style = bar"))
        XCTAssertTrue(text.contains("cursor-style-blink = false"))
        XCTAssertTrue(text.contains("adjust-cell-height = -6%"))
        XCTAssertTrue(text.contains("minimum-contrast = 4.5"))
        XCTAssertTrue(text.contains("theme = Nord\n"), "by its name in the pack: \(text)")
        let config = configuration.config()
        XCTAssertEqual(config.fontFamily, ["Fira Code"])
        XCTAssertEqual(config.cursorStyle, .bar)
        XCTAssertEqual(config.cursorBlink, false)
        XCTAssertEqual(config.adjustCellHeight, .percent(0.94))
        XCTAssertEqual(config.minimumContrast, 4.5)

        // The default names Source Code Pro, as the Mac's; blinking leaves the program's choice.
        let plain = TerminalStyle().applied(to: TerminalConfiguration()).text
        XCTAssertTrue(plain.contains("font-family = Source Code Pro"))
        XCTAssertFalse(plain.contains("cursor-style-blink"))
        XCTAssertFalse(plain.contains("adjust-cell-height"), "Normal keeps the font's own rows")
        XCTAssertTrue(plain.contains("theme = dispatch-black\n"))
        XCTAssertNil(TerminalConfiguration().config().cursorBlink)
        // JetBrains Mono is TermApple's own face: no family.
        var jetBrains = TerminalStyle()
        jetBrains.font = .jetBrainsMono
        XCTAssertFalse(jetBrains.applied(to: TerminalConfiguration()).text.contains("font-family"))
    }

    /// Settings' change reaches an open terminal at once; its own (pinched) size and pasteboard access stay.
    func testAnOpenTerminalRestylesAndKeepsItsSize() async throws {
        let store = defaults()
        var start = TerminalConfiguration()
        start.fontSize = 17
        let terminal = try await TestSupport.fixtureTerminal(Data("$ ".utf8))
        let presence = TerminalPresence(feed: terminal.feed, configuration: start)
        XCTAssertFalse(presence.session.drawsBoldBright)
        let settings = MobileSettings(defaults: store)
        settings.boldIsBright = true
        settings.cursor = .underline
        settings.terminalFont = "Source Code Pro"
        try await TestSupport.eventually { presence.configuration.fontFamily == "Source Code Pro" }
        XCTAssertEqual(presence.configuration.fontSize, 17, "the terminal's own size")
        XCTAssertTrue(presence.configuration.boldIsBright)
        XCTAssertEqual(presence.configuration.cursor, .underline)
        XCTAssertEqual(presence.configuration.fontFamily, "Source Code Pro")
        XCTAssertEqual(presence.session.config.cursorStyle, .underline)
        XCTAssertEqual(presence.session.config.fontFamily, ["Source Code Pro"])
        XCTAssertTrue(presence.session.drawsBoldBright, "bold draws bright at once")
        XCTAssertFalse(presence.configuration.clipboardWrite, "a helper feed's writes stay denied")
    }

    /// A colour scheme from Settings reaches the open terminal's view: the background around the grid follows at once.
    func testASchemeChangeRepaintsTheViewsBackground() async throws {
        let store = defaults()
        let terminal = try await TestSupport.fixtureTerminal(Data("$ ".utf8))
        let presence = TerminalPresence(feed: terminal.feed, configuration: TerminalConfiguration())
        let view = TerminalHostView(presence: presence)
        func rgb(_ color: UIColor?) -> [Int] {
            var (r, g, b, a) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
            color?.getRed(&r, green: &g, blue: &b, alpha: &a)
            return [r, g, b].map { Int(($0 * 255).rounded()) }
        }
        XCTAssertEqual(rgb(view.backgroundColor), [0, 0, 0], "dispatch-black")
        let light = try XCTUnwrap(TerminalSchemes.all().first { !$0.isDark })
        presence.restyle({ var style = TerminalStyle(store); style.scheme = light.file; return style }())
        let bg = presence.session.background
        XCTAssertNotEqual([Int(bg.r), Int(bg.g), Int(bg.b)], [0, 0, 0])
        XCTAssertEqual(rgb(view.backgroundColor), [Int(bg.r), Int(bg.g), Int(bg.b)], "\(light.file)'s background")
    }

    func testTheOfferedFontsAreBundledAndRegistered() {
        MobileFonts.register()
        XCTAssertEqual(TerminalFont.all.first?.name, "Source Code Pro", "the default first")
        XCTAssertEqual(TerminalFont.all.filter(\.system).map(\.name), ["Menlo"])
        // The Mac's list and order (`SettingsView.fontMenuChoices`): the default, the system's, then Dispatch's own by name.
        XCTAssertEqual(TerminalFont.all.map(\.name), [
            "Source Code Pro", "Menlo", "0xProto", "Cascadia Code", "CommitMono", "Departure Mono", "Fira Code", "Geist Mono",
            "Hasklig", "IBM Plex Mono", "Inconsolata", "Intel One Mono", "Ioskeley Mono Term", "JetBrains Mono",
            "Latin Modern Mono", "Maple Mono", "Rec Mono Casual", "Victor Mono",
        ])
        for font in TerminalFont.all {
            XCTAssertFalse(UIFont.fontNames(forFamilyName: font.name).isEmpty, "\(font.name) is registered")
        }
        XCTAssertEqual(TerminalFont.named("Comic Mono"), .sourceCodePro)
    }

    func testSchemesAreDispatchsThenGhosttysWithSwatches() throws {
        let schemes = TerminalSchemes.all()
        XCTAssertEqual(schemes.prefix(3).map(\.title), ["Dispatch", "Dispatch Night", "Dispatch Darkroom"])
        XCTAssertFalse(schemes.contains { $0.file == "dispatch" }, "Dispatch Gray is the Mac's only")
        let themes = System.checkout.appendingPathComponent("Vendor/Term/Resources/ghostty/themes")
        let files = try FileManager.default.contentsOfDirectory(atPath: themes.path)
        XCTAssertEqual(schemes.map(\.file).sorted(), (["dispatch-black", "dispatch-night", "dispatch-darkroom"] + files).sorted(), "Every bundled theme")
        let nord = try XCTUnwrap(schemes.first { $0.file == "Nord" })
        XCTAssertTrue(nord.isDark)
        XCTAssertEqual(nord.accents.count, 6)
        XCTAssertTrue(schemes.contains { !$0.isDark }, "light schemes too")
        XCTAssertNil(TerminalSchemes.text("../Info.plist"), "bundled names only")
        XCTAssertFalse(FileManager.default.fileExists(atPath: Bundle.main.bundleURL.appendingPathComponent("themes").path), "no file per theme")

        let parsed = TerminalSchemes.parse("background = #102030\nforeground=#ffffff\npalette = 1=#ff0000\npalette = 9=#00ff00\n# x = y\n",
                                           file: "Test")
        XCTAssertEqual(parsed.background, .init(16, 32, 48))
        XCTAssertEqual(parsed.accents, [.init(255, 0, 0)], "red to cyan: 1 to 6 only")
        XCTAssertEqual(parsed.title, "Test")
    }

    /// A phone that chose Dispatch Gray shows Dispatch; a scheme the app does not have is no choice either.
    func testARetiredOrMissingSchemeIsDispatch() {
        XCTAssertNil(TerminalSchemes.stored("dispatch"))
        XCTAssertNil(TerminalSchemes.stored("No Such Scheme"))
        XCTAssertEqual(TerminalSchemes.stored("dispatch-night"), "dispatch-night")
        let store = defaults()
        store.set("dispatch", forKey: MobileSettings.terminalSchemeKey)
        XCTAssertEqual(TerminalStyle(store).scheme, TerminalConfiguration.defaultScheme)
    }

    /// Chat follows the scheme (`ChatPalette`): Dispatch keeps the app's own colours; another scheme on the app's side
    /// gives its background, text and accent; one on the other side keeps the app's; the night schemes are outlined.
    @MainActor func testChatFollowsTheSchemeOnItsSide() throws {
        XCTAssertEqual(ChatPalette.current(file: "dispatch-black", dark: true), .standard)
        XCTAssertEqual(ChatPalette.current(file: nil, dark: true), .standard)
        XCTAssertEqual(ChatPalette.current(file: "dispatch", dark: true), .standard, "retired: Dispatch's")
        let nord = ChatPalette.current(file: "Nord", dark: true)
        XCTAssertTrue(nord.themed)
        XCTAssertNotNil(nord.agentFill)
        XCTAssertTrue(nord.glass)
        XCTAssertEqual(ChatPalette.current(file: "Nord", dark: false), .standard, "a dark scheme in light mode")
        for night in ["dispatch-night", "dispatch-darkroom"] {
            let palette = ChatPalette.current(file: night, dark: true)
            XCTAssertTrue(palette.themed, night)
            XCTAssertNil(palette.agentFill, night)
            if night == "dispatch-night" {
                XCTAssertNotNil(palette.userFill, "Night fills the user's bubbles, as Dispatch")
                XCTAssertNil(palette.userBorder)
            } else {
                XCTAssertNil(palette.userFill, night)
            }
            XCTAssertNotNil(palette.agentBorder, night)
            XCTAssertFalse(palette.glass, night)
        }
        let derived = try XCTUnwrap(ChatPalette.derived(file: "Test", text: "background = #000000\nforeground = #c0c0c0\npalette = 5=#ff00ff\n"))
        XCTAssertTrue(derived.dark)
        XCTAssertEqual(derived.palette.syntax.id, "Test")
    }

    // MARK: Appearance

    /// The root applies Appearance live: its scheme on the window, UIKit's tint the app's accent.
    func testTheRootAppliesTheAppearance() async throws {
        let store = defaults()
        store.set("system", forKey: MobileAppearance.key)
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 200, height: 200)
        window.rootViewController = UIHostingController(rootView: Color.canvas.mobileAppearance(defaults: store))
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        try await TestSupport.eventually { window.overrideUserInterfaceStyle == .unspecified }
        // The window takes the tint once the root's probe is in it.
        let accent = UIColor.dispatch("AccentColor").resolvedColor(with: window.traitCollection)
        try await TestSupport.eventually { (window.tintColor as UIColor?)?.resolvedColor(with: window.traitCollection) == accent }
        store.set("light", forKey: MobileAppearance.key)
        try await TestSupport.eventually { window.overrideUserInterfaceStyle == .light }
        store.set("dark", forKey: MobileAppearance.key)
        try await TestSupport.eventually { window.overrideUserInterfaceStyle == .dark }
    }

    /// Choosing a scheme repaints what is open in its colours and back (`SchemeColors`), without making the screens anew:
    /// Settings, where it is chosen, is one of them.
    func testChoosingASchemeRepaintsTheOpenScreens() async throws {
        final class Seen { var appeared = 0 }
        struct Screen: View {
            let seen: Seen
            var body: some View {
                List { Group { Text("Row") }.schemeRows() }
                    .schemeForm()
                    .overlay { Color.canvas.onAppear { seen.appeared += 1 } }
            }
        }
        let store = defaults(), seen = Seen()
        store.set("dark", forKey: MobileAppearance.key)
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 200, height: 200)
        window.rootViewController = UIHostingController(rootView: Screen(seen: seen).mobileAppearance(defaults: store))
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        /// The middle of the window as drawn, 0...255.
        func drawn() -> [Int] {
            var pixel = [UInt8](repeating: 0, count: 4)
            let context = CGContext(data: &pixel, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
                                    space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
            context.translateBy(x: -100, y: -100)
            UIGraphicsPushContext(context)
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            UIGraphicsPopContext()
            return pixel.prefix(3).map(Int.init)
        }
        func near(_ color: [Int]) -> Bool { zip(drawn(), color).allSatisfy { abs($0 - $1) <= 2 } }
        try await TestSupport.eventually { near([0, 0, 0]) }
        store.set("Nord", forKey: MobileSettings.terminalSchemeKey)
        try await TestSupport.eventually { near([0x2e, 0x34, 0x40]) }
        XCTAssertEqual(window.traitCollection.drawnScheme?.file, "Nord")
        // Turned light, the light side's scheme, for the terminals too.
        store.set("iTerm2 Solarized Light", forKey: MobileSettings.terminalSchemeLightKey)
        let restyled = expectation(forNotification: TerminalStyle.changed, object: store)
        store.set("light", forKey: MobileAppearance.key)
        try await TestSupport.eventually { near([0xfd, 0xf6, 0xe3]) }
        await fulfillment(of: [restyled], timeout: 5)
        XCTAssertEqual(TerminalStyle(store).scheme, "iTerm2 Solarized Light")
        store.set("dark", forKey: MobileAppearance.key)
        store.set("dispatch-night", forKey: MobileSettings.terminalSchemeKey)
        try await TestSupport.eventually { near([0, 0, 0]) }
        XCTAssertNil(window.traitCollection.drawnScheme)
        XCTAssertEqual(seen.appeared, 1, "the same screen throughout")
    }

    // MARK: Chat

    func testChatTypographyFollowsTheSettings() {
        let store = defaults()
        XCTAssertEqual(ChatTypography(store), ChatTypography())
        store.set("Same as code", forKey: MobileSettings.chatFontKey)
        store.set("smaller", forKey: MobileSettings.chatTextSizeKey)
        store.set("Fira Code", forKey: MobileSettings.terminalFontKey)
        store.set("relaxed", forKey: MobileSettings.lineSpacingKey)
        let typography = ChatTypography(store)
        XCTAssertEqual(typography.lineSpacing, .relaxed)
        XCTAssertEqual(ChatTypography().bodySpacing, 2, "the bubbles' spacing at Normal")
        XCTAssertGreaterThan(typography.bodySpacing, 2)
        XCTAssertLessThan(ChatTypography(lineSpacing: .tight).bodySpacing, 2)
        XCTAssertEqual(typography.font, .sameAsCode)
        XCTAssertEqual(typography.size, .smaller)
        XCTAssertEqual(typography.family(.sameAsCode), "Fira Code", "the terminal's font")
        XCTAssertNil(typography.family(.system))
        XCTAssertEqual(typography.family(.comicSans), "Chalkboard SE", "iOS's stand-in")
        // New York and San Francisco (drawn in SF Rounded): the system font's designs, at the chosen style.
        XCTAssertNil(typography.family(.newYork))
        XCTAssertEqual(ChatTypography(font: .newYork).body, Font.system(.callout, design: .serif))
        XCTAssertEqual(ChatTypography(font: .system).body, Font.system(.callout, design: .rounded))
        XCTAssertEqual(ChatTextSize.allCases.map(\.points), [15, 16, 17])
        XCTAssertEqual(ChatFontChoice.sameAsCode.sample(terminalFont: "Fira Code", size: 15), "Fira Code 15, as the terminal.")
    }

    /// Latin Modern Roman is bundled, drawn by PostScript name at the Mac's size, bolding in its own family.
    func testLatinModernRomanIsBundled() {
        MobileFonts.register()
        for name in ["LMRoman10-Regular", "LMRoman10-Bold", "LMRoman10-Italic", "LMRoman10-BoldItalic"] {
            XCTAssertNotNil(UIFont(name: name, size: 12), name)
        }
        XCTAssertEqual(ChatTypography().family(.latinModernRoman), "LMRoman10-Regular")
        XCTAssertEqual(ChatTypography(font: .latinModernRoman).body, Font.custom("LMRoman10-Regular", size: 16 * 1.126, relativeTo: .callout))
    }

    /// A bubble draws in the environment's size: Larger is taller than Default, Default than Smaller.
    func testBubblesFollowTheChatTextSize() {
        func height(_ size: ChatTextSize, _ font: ChatFontChoice = .system) -> CGFloat {
            let text = "The migration plan is ready: run it on staging first, then production, and watch the logs."
            let bubble = ChatBubble(side: .agent) { Text(text) }
                .environment(\.chatTypography, ChatTypography(font: font, size: size))
                .environment(\.chatColumnWidth, 300)
            return UIHostingController(rootView: bubble).sizeThatFits(in: CGSize(width: 300, height: 2000)).height
        }
        XCTAssertLessThan(height(.smaller), height(.standard))
        XCTAssertLessThan(height(.standard), height(.larger))
        XCTAssertNotEqual(height(.standard, .sameAsCode), height(.standard), "a monospaced font sets the text differently")
    }

    /// Code follows the chat's text size: three points under it in blocks, a little under it inline.
    func testCodeScalesWithTheChatTextSize() {
        let standard = ChatTypography(size: .standard), larger = ChatTypography(size: .larger)
        XCTAssertEqual(standard.code, Font.custom("Source Code Pro", size: 13, relativeTo: .callout))
        XCTAssertEqual(larger.code, Font.custom("Source Code Pro", size: 14, relativeTo: .body))
        XCTAssertEqual(standard.inlineCode, Font.custom("Source Code Pro", size: 15, relativeTo: .callout))
        XCTAssertNotEqual(ChatTypography(size: .smaller).inlineCode, standard.inlineCode)
    }

    /// Inline code (paths, commands) takes the terminal's font; other runs keep the bubble's.
    func testInlineCodeUsesTheTerminalFont() {
        let code = Font.custom("Fira Code", size: 13)
        let text = MobileChatMarkdown.text("Open `src/app.swift` now", code: code)
        let runs = text.runs.map { (String(text[$0.range].characters), $0.font) }
        XCTAssertEqual(runs.first { $0.0 == "src/app.swift" }?.1, code)
        XCTAssertNil(runs.first { $0.0.hasPrefix("Open") }?.1)
    }

    // MARK: Screens

    /// The labels `view` exposes once all of `expected` show (an XCTAssert on the result names a missing one).
    private func labels<V: View>(_ view: V, height: CGFloat = 1400, expected: [String]) async throws -> [String] {
        AccessibilityLabelTests.enableAccessibility()
        let found = await TestSupport.windowScene()
        let window = UIWindow(windowScene: try XCTUnwrap(found))
        window.frame = CGRect(x: 0, y: 0, width: 402, height: height)
        window.rootViewController = UIHostingController(rootView: view)
        window.isHidden = false
        defer { AppReplay.retire { window.isHidden = true } }
        var labels: [String] = []
        try await TestSupport.eventually(diagnostic: "Elements: \(labels)") {
            labels = AccessibilityLabelTests.elements(in: window).compactMap { $0.accessibilityLabel }
            return Set(expected).isSubset(of: labels)
        }
        return labels
    }

    /// G1 and its screens: the rows, with the values they show.
    func testSettingsAndItsScreensShowTheirRows() async throws {
        let composition = ResilienceFixture.composition(try await TestSupport.fixtureSessions([ResilienceFixture.host("studio")], active: true))
        composition.settings.terminalFont = "Fira Code"
        composition.settings.chatFont = .comicSans
        let settings = composition.settings
        func rows<V: View>(_ screen: V, _ expected: [String]) async throws -> [String] {
            try await labels(NavigationStack { screen }.environment(composition.hosts), height: 1800, expected: expected)
        }
        _ = try await labels(SettingsView(composition: composition).environment(composition.hosts),
                             expected: ["Appearance, Dispatch", "Text", "Chat", "Notifications, Sound", "Privacy & data"])
        _ = try await rows(LooksSettingsView(settings: settings),
                           ["Color scheme, Dispatch", "Color blindness, Off", "Color-code hosts", "Show git branches", "Agent rows, 2 lines"])
        _ = try await rows(TextSettingsView(settings: settings),
                           ["Font, Fira Code", "Improve text contrast, Light themes", "Font, Comic Sans", "Line spacing, Normal"])
        _ = try await rows(ChatSettingsView(settings: settings), ["Show code keys in chat", "Dictation, Apple"])
        let privacy = try await rows(PrivacySettingsView(composition: composition, settings: settings, removed: {}),
                                     ["Ask before unsafe pastes", "Plain SSH programs can copy", "Keep a chat log", "Safety overview",
                                      "Remove all data…"])
        XCTAssertFalse(privacy.contains("Remove all data except SSH keys"), "one button, which asks")
    }

    /// G2: every font by name, the selected one marked; a tap chooses.
    func testTerminalFontScreen() async throws {
        let settings = MobileSettings(defaults: defaults())
        _ = try await labels(NavigationStack { TerminalFontSettingsView(settings: settings) }, height: 2600,
                             expected: TerminalFont.all.map(\.name) + ["Ligatures", "Bold text as bright colors", "Cursor, Block", "Blinking cursor"])
    }

    /// G3: the fonts by name.
    func testChatFontScreen() async throws {
        let settings = MobileSettings(defaults: defaults())
        _ = try await labels(NavigationStack { ChatFontSettingsView(settings: settings) },
                             expected: ChatFontChoice.allCases.map(\.rawValue) + ["Larger"])
    }

    /// G5: the three events, the sound and the text (the badge always counts: no switch).
    func testNotificationsScreen() async throws {
        let composition = ResilienceFixture.composition(ResilienceFixture.sessions([]))
        _ = try await labels(NavigationStack { NotificationSettingsView(composition: composition) },
                             expected: ["Needs you", "Finished", "Failed or disconnected", "Sound, Default", "Show message text", "Background refresh"])
    }
}

/// Settings' Ligatures (the Mac's `fontLigatures`): on by default; off, the terminal's config turns the font's ligature
/// features off as the Mac's does, and the open terminals take it at once.
extension SettingsStyleTests {
    func testLigaturesReachTheConfiguration() {
        let store = defaults()
        let settings = MobileSettings(defaults: store)
        XCTAssertTrue(settings.ligatures, "on by default")
        XCTAssertFalse(TerminalStyle(store).applied(to: TerminalConfiguration()).text.contains("font-feature"))
        let posted = expectation(forNotification: TerminalStyle.changed, object: store)
        settings.ligatures = false
        wait(for: [posted], timeout: 1)
        XCTAssertEqual(store.object(forKey: MobileSettings.ligaturesKey) as? Bool, false)
        let text = TerminalStyle(store).applied(to: TerminalConfiguration()).text
        XCTAssertTrue(text.contains("font-feature = -calt, -liga, -dlig"), text)
        XCTAssertFalse(MobileSettings(defaults: store).ligatures, "kept")
    }
}

/// San Francisco draws in SF Rounded, which has no italic: emphasized runs carry San Francisco's italic (bold for both
/// emphases, semibold in small headings), inline code keeps the terminal's font, and New York italicizes itself.
extension SettingsStyleTests {
    func testRoundedEmphasisDrawsSanFranciscoItalic() throws {
        let emphasis = try XCTUnwrap(ChatTypography(font: .system).emphasis)
        XCTAssertEqual(emphasis, Font.system(.callout, design: .default).italic())
        XCTAssertNil(ChatTypography(font: .newYork).emphasis)
        XCTAssertFalse(ChatFontChoice.allCases.map(\.rawValue).contains("SF Rounded"), "San Francisco is the rounded choice")
        let code = Font.custom("Fira Code", size: 13)
        let value = MobileChatMarkdown.text("*soft* **firm** ***both*** `*code*`", code: code, emphasis: emphasis)
        let fonts = Dictionary(value.runs.map { (String(value[$0.range].characters), $0.font) }, uniquingKeysWith: { first, _ in first })
        XCTAssertEqual(fonts["soft"] ?? nil, emphasis)
        XCTAssertEqual(fonts["firm"] ?? nil, nil, "bold alone draws in the chat font")
        XCTAssertEqual(fonts["both"] ?? nil, emphasis.bold())
        XCTAssertEqual(fonts["*code*"] ?? nil, code)
        var marker = ChatSearchMarker(query: "", current: nil)
        let blocks = MobileChatMarkdownView.contents("# Big *one*\n\n### Small *one*", emphasis: emphasis, marker: &marker).blocks
        let emphasized = blocks.map { block -> Font? in
            guard case .text(_, let text) = block else { return nil }
            return text.runs.first { String(text[$0.range].characters) == "one" }?.font
        }
        XCTAssertEqual(emphasized, [nil, emphasis.weight(.semibold)], "the first two heading levels draw in system styles")
    }
}
