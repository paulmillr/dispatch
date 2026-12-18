import DispatchCore
import AppKit
import SwiftUI
import Vision
import XCTest
import DispatchWire
@testable import DispatchApp

@MainActor
final class SettingsSynchronizationTests: RecordedCase {
    func testHostColorChoicesPersistApplyAndDropUnknownColors() throws {
        let tint = HostTint(hostID: "host-color-fixture:501")
        XCTAssertEqual(tint.machine, HostTint(hostID: "host-color-fixture:0").machine, "Every login on a machine shares its color")
        let decoded = try JSONDecoder().decode(Preferences.self, from: Data(#"{"fontSize":14,"hostColors":{"a":"blue","b":"chartreuse"}}"#.utf8))
        XCTAssertEqual(decoded.hostColors, ["a": .blue], "An unknown color drops only that choice")
        XCTAssertEqual(decoded.fontSize, 14)
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file), colors = HostColorStore.shared, themes = SidebarThemeStore.shared
        let previous = (colors.choices, colors.persist, themes.current)
        defer { AppReplay.retire { colors.choices = previous.0; colors.persist = previous.1; themes.current = previous.2 } }
        colors.choices = [:]
        colors.persist = { choices in
            var values = store.values; values.hostColors = choices; try? store.save(values)
        }
        themes.current = .dark
        let automatic = NSColor(tint.color).usingColorSpace(.sRGB)
        colors.choose(.blue, for: tint.machine)
        XCTAssertEqual(SettingsStore(file: file).values.hostColors, [tint.machine: .blue])
        let tone = HostTint.Tone.darkColor
        XCTAssertEqual(NSColor(tint.color).usingColorSpace(.sRGB),
                       NSColor(HostTint.oklch(tone.lightness, tone.chroma, HostColor.blue.hue)).usingColorSpace(.sRGB))
        colors.choose(nil, for: tint.machine)
        XCTAssertEqual(SettingsStore(file: file).values.hostColors, [:])
        XCTAssertEqual(NSColor(tint.color).usingColorSpace(.sRGB), automatic)
    }

    /// The sidebar takes the scheme's background and its divider the scheme's hairline, always, but only while the
    /// scheme is as dark or light as the app (the sidebar's text keeps the app's colors).
    func testSidebarFollowsTerminalOnlyWithASchemeOfTheAppsSide() throws {
        let store = ChatThemeStore.shared, themes = SidebarThemeStore.shared
        let previous = (store.current, themes.current)
        defer { store.current = previous.0; themes.current = previous.1 }
        themes.current = .dark
        var scheme = ChatTheme()
        scheme.terminal = Color(red: 0.18, green: 0.2, blue: 0.25); scheme.hairline = Color(red: 0.3, green: 0.32, blue: 0.37)
        scheme.isDark = true
        store.current = scheme
        XCTAssertEqual(SidebarFill.color, scheme.terminal)
        XCTAssertEqual(SidebarFill.divider, scheme.hairline)
        // A light scheme under the dark app: the sidebar keeps its own fill and divider.
        scheme.isDark = false
        store.current = scheme
        XCTAssertNil(SidebarFill.color)
        XCTAssertEqual(SidebarFill.divider, Chrome.palette.sidebarDivider)
    }

    /// Settings › Theme › Appearance › Color-code remote hosts: on by default; off keeps remote chrome but draws it without hue.
    func testHostColorsSettingDefaultsOnAndDrawsNeutralWhenOff() throws {
        XCTAssertTrue(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).showHostColors)
        var preferences = Preferences(); preferences.showHostColors = false
        let decoded = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences))
        XCTAssertFalse(decoded.showHostColors)
        let colors = HostColorStore.shared, themes = SidebarThemeStore.shared
        let previous = (colors.enabled, themes.current)
        defer { AppReplay.retire { colors.enabled = previous.0; themes.current = previous.1 } }
        themes.current = .dark
        let tint = HostTint(hostID: "host-colors-off-fixture").showing(.red)
        colors.enabled = true
        let tone = HostTint.Tone.darkColor
        XCTAssertEqual(NSColor(tint.color).usingColorSpace(.sRGB),
                       NSColor(HostTint.oklch(tone.lightness, tone.chroma, HostColor.red.hue)).usingColorSpace(.sRGB))
        colors.enabled = false
        let neutral = try XCTUnwrap(NSColor(tint.color).usingColorSpace(.sRGB))
        XCTAssertEqual(neutral.redComponent, neutral.greenComponent, accuracy: 0.002)
        XCTAssertEqual(neutral.greenComponent, neutral.blueComponent, accuracy: 0.002)
        XCTAssertEqual(NSColor(tint.showing(.blue).color).usingColorSpace(.sRGB), neutral, "Every host draws the same gray")
    }

    /// Settings › Keys saves modifier names; a file whose groups clash keeps the defaults, not the other settings.
    /// A settings file Dispatch cannot use whole never becomes defaults on disk: a missing starting folder keeps the
    /// file (new tabs start in the home folder meanwhile), an invalid field falls back alone, and an unreadable file is
    /// moved aside by the first save instead of being written over.
    func testSettingsThatFailToLoadAreNeverWrittenOver() throws {
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = directory.appendingPathComponent("settings.json")
        let unmounted = directory.appendingPathComponent("unmounted-drive").path
        var saved = Preferences()
        saved.autoApproveUnsafePastes = false
        saved.startingDirectory = unmounted
        try JSONEncoder().encode(saved).write(to: file)
        let store = SettingsStore(file: file)
        XCTAssertNil(store.error)
        XCTAssertEqual(store.values, saved, "A missing starting folder keeps every setting")
        XCTAssertEqual(store.values.startingFolder, System.home.path, "New tabs start in the home folder meanwhile")
        var changed = store.values
        changed.fontSize = 15
        try store.save(changed)
        XCTAssertEqual(SettingsStore(file: file).values.startingDirectory, unmounted, "Saving something else keeps the folder")
        changed.startingDirectory = directory.appendingPathComponent("never-made").path
        XCTAssertThrowsError(try store.save(changed), "A newly chosen folder must exist")
        changed.startingDirectory = directory.path
        try store.save(changed)
        XCTAssertEqual(store.values.startingFolder, directory.path)

        // One invalid field (a hand edit) falls back alone.
        try Data(#"{"fontSize": 99, "theme": "", "autoApproveUnsafePastes": false}"#.utf8).write(to: file)
        let repaired = SettingsStore(file: file)
        XCTAssertEqual(repaired.values.fontSize, 32)
        XCTAssertEqual(repaired.values.theme, Preferences().theme)
        XCTAssertFalse(repaired.values.autoApproveUnsafePastes, "The rest of the file stays")
        XCTAssertFalse(repaired.unreadable)
        XCTAssertEqual(repaired.error, "Some settings were invalid and use their defaults: font size, theme.")

        // An unreadable file: defaults until a save, which moves it aside first.
        let broken = Data(#"{"fontSize": "large", "autoApproveUnsafePastes": false}"#.utf8)
        try broken.write(to: file)
        let unreadable = SettingsStore(file: file)
        XCTAssertTrue(unreadable.unreadable)
        XCTAssertEqual(unreadable.values, Preferences())
        XCTAssertNotNil(unreadable.error)
        XCTAssertFalse(LocalAgentsConsent.shouldAsk(unreadable), "The setup sheet does not ask over unreadable settings")
        XCTAssertEqual(try Data(contentsOf: file), broken, "Loading changes nothing")
        var fresh = unreadable.values
        fresh.fontSize = 16
        try unreadable.save(fresh)
        XCTAssertFalse(unreadable.unreadable)
        let kept = try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("settings.unreadable-") && $0.hasSuffix(".json") }
        XCTAssertEqual(kept.count, 1)
        XCTAssertEqual(try Data(contentsOf: directory.appendingPathComponent(kept[0])), broken, "The unreadable file is kept as it was")
        XCTAssertEqual(unreadable.error, "Settings that could not be read are kept in \(directory.appendingPathComponent(kept[0]).path).")
        XCTAssertEqual(SettingsStore(file: file).values.fontSize, 16)
        try unreadable.save(fresh)
        XCTAssertNil(unreadable.error)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix("settings.unreadable-") }.count, 1, "Only that file is moved aside")
    }

    func testKeyGroupsDefaultsPersistenceAndValidation() throws {
        let defaults = try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).keyGroups
        XCTAssertEqual([defaults.spaces, defaults.tabs, defaults.splits], [[.shift, .command], .command, .control])
        // [ and ] step through spaces and tabs with their digits' modifiers, always with ⌘ so they never type into a
        // shell, and never on a chord another step already holds.
        XCTAssertEqual(defaults.steps.spaces, [.shift, .command]); XCTAssertEqual(defaults.steps.tabs, .command)
        var stepping = KeyGroups(); stepping.tabs = .control
        XCTAssertEqual(stepping.steps.tabs, [.control, .command], "⌃[ is Escape")
        stepping.spaces = [.option, .command]
        XCTAssertNil(stepping.steps.spaces, "⌥⌘[ / ⌥⌘] stays with panes")
        let clashing = try JSONDecoder().decode(Preferences.self, from: Data(#"{"fontSize":14,"keyGroups":{"spaces":["command"],"tabs":["command"]}}"#.utf8))
        XCTAssertEqual(clashing.keyGroups, KeyGroups())
        XCTAssertEqual(clashing.fontSize, 14)
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        var preferences = Preferences()
        preferences.keyGroups.spaces = [.option, .command]
        preferences.keyGroups.tabs = [.control, .shift]
        try store.save(preferences)
        XCTAssertEqual(SettingsStore(file: file).values, preferences)
        let saved = try JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any]
        XCTAssertEqual(saved?["keyGroups"] as? [String: [String]],
                       ["spaces": ["option", "command"], "tabs": ["control", "shift"], "splits": ["control"]])
        for invalid: NSEvent.ModifierFlags in [.shift, .control] {
            var rejected = preferences
            rejected.keyGroups.spaces = invalid
            XCTAssertThrowsError(try store.save(rejected), "\(invalid)")
        }
        XCTAssertEqual(SettingsStore(file: file).values, preferences)
        // No modifiers unbinds a group, even two at once: it keeps no shortcut, so its digits stay typing.
        var unbound = preferences
        unbound.keyGroups.spaces = []; unbound.keyGroups.tabs = []
        try store.save(unbound)
        XCTAssertEqual(SettingsStore(file: file).values.keyGroups, unbound.keyGroups)
        XCTAssertFalse(ApplicationMenu.claimsShortcut(keyCode: 18, modifiers: [], groups: unbound.keyGroups), "A plain 1 is typing")
        XCTAssertTrue(ApplicationMenu.claimsShortcut(keyCode: 18, modifiers: .control, groups: unbound.keyGroups))
        XCTAssertNil(unbound.keyGroups.steps.spaces); XCTAssertNil(unbound.keyGroups.steps.tabs)
        XCTAssertNil(unbound.keyGroups.shortcut(\.spaces, "1…9"))
    }

    func testHostHighlightModesDrawBorderOrTintNotBoth() async throws {
        try DesktopTestSupport.requireUnlocked()
        let window = NSWindow(contentRect: NSRect(x: 600, y: 0, width: 240, height: 160),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let tint = HostTint(hostID: "remote-highlight-fixture")
        let preview = NSHostingView(rootView: RemoteTabHighlightPreview(highlight: .fade, tint: tint))
        window.contentView = preview; window.orderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        func pixel(_ bitmap: NSBitmapImageRep, y: CGFloat) throws -> NSColor {
            try XCTUnwrap(bitmap.colorAt(x: bitmap.pixelsWide / 2, y: Int(y * CGFloat(bitmap.pixelsHigh) / 160))?.usingColorSpace(.sRGB))
        }
        func difference(_ a: NSColor, _ b: NSColor) -> CGFloat {
            max(abs(a.redComponent - b.redComponent), abs(a.greenComponent - b.greenComponent), abs(a.blueComponent - b.blueComponent))
        }
        // Liquid Glass's fade and flat chrome's border-only (RemoteTabHighlight.current).
        for style: RemoteTabHighlight in [.fade, .border, .fade] {
            preview.rootView = RemoteTabHighlightPreview(highlight: style, tint: tint)
            try await Task.sleep(for: .milliseconds(150))
            let snapshot = try await PresentationTestSupport.capture(window, named: "remote-tab-highlight-\(style)", in: "remote-highlight-validation")
            let background = try pixel(snapshot.bitmap, y: 140)
            if style == .border { XCTAssertGreaterThan(difference(try pixel(snapshot.bitmap, y: 1), background), 0.05, "Border-only draws the top border") }
            else { XCTAssertLessThan(difference(try pixel(snapshot.bitmap, y: 1), try pixel(snapshot.bitmap, y: 15)), 0.005, "Fade tints without a top border") }
            // On dark palettes the plain strip keeps a neutral hairline at its foot (y = 29.5).
            for y: CGFloat in style == .border && Chrome.palette.isDark ? [15, 40, 70] : [15, 29.5, 40, 70] {
                let delta = difference(try pixel(snapshot.bitmap, y: y), background)
                if style == .border { XCTAssertLessThan(delta, 0.005, "Border-only removes the strip tint, bottom rule and fade at y=\(y)") }
                else { XCTAssertGreaterThan(delta, 0.005, "Fade tints the strip and washes below it at y=\(y)") }
            }
        }
        // With no strip to tint, Liquid Glass falls back to the border alone.
        preview.rootView = RemoteTabHighlightPreview(highlight: .fade, tint: tint, strip: false)
        try await Task.sleep(for: .milliseconds(150))
        let stripless = try await PresentationTestSupport.capture(window, named: "remote-tab-highlight-stripless", in: "remote-highlight-validation")
        let ground = try pixel(stripless.bitmap, y: 140)
        XCTAssertGreaterThan(difference(try pixel(stripless.bitmap, y: 1), ground), 0.05, "A stripless pane keeps the border")
        for y: CGFloat in [15, 40, 70] {
            XCTAssertLessThan(difference(try pixel(stripless.bitmap, y: y), ground), 0.005, "The border replaces the wash at y=\(y)")
        }
        // Border-only: an offline host keeps its border without fill; a local tab draws nothing.
        var offline = tint; offline.offline = true
        for tint in [offline, nil] {
            preview.rootView = RemoteTabHighlightPreview(highlight: .border, tint: tint)
            try await Task.sleep(for: .milliseconds(150))
            let snapshot = try await PresentationTestSupport.capture(window)
            let background = try pixel(snapshot.bitmap, y: 140)
            XCTAssertLessThan(difference(try pixel(snapshot.bitmap, y: 40), background), 0.005)
            if tint == nil { XCTAssertLessThan(difference(try pixel(snapshot.bitmap, y: 1), background), 0.005) }
            else { XCTAssertGreaterThan(difference(try pixel(snapshot.bitmap, y: 1), background), 0.05) }
        }
    }

    /// Colorblind mode: hosts step in lightness as well as hue, so the eight stay apart as that vision's viewers see
    /// them; labels still read on the sidebar and edges still show on the window in every theme. Git's added, modified
    /// and deleted take the terminal scheme's colors, which that mode's schemes keep apart.
    func testColorblindHostAndChangeColorsStayApartAndReadable() {
        let store = SidebarThemeStore.shared, colors = HostColorStore.shared, chat = ChatThemeStore.shared
        let previous = (store.current, colors.vision, colors.enabled, chat.current)
        defer { AppReplay.retire { store.current = previous.0; colors.vision = previous.1; colors.enabled = previous.2; chat.current = previous.3 } }
        colors.enabled = true
        func srgb(_ color: Color, over ground: Color) -> ThemeColor {
            let fill = NSColor(color).usingColorSpace(.sRGB)!, base = NSColor(ground).usingColorSpace(.sRGB)!
            let a = fill.alphaComponent
            return ThemeColor(red: fill.redComponent * a + base.redComponent * (1 - a),
                              green: fill.greenComponent * a + base.greenComponent * (1 - a),
                              blue: fill.blueComponent * a + base.blueComponent * (1 - a))
        }
        func contrast(_ color: Color, on ground: Color) -> Double { srgb(color, over: ground).contrast(with: srgb(ground, over: ground)) }
        let tints = HostColor.allCases.map { HostTint(hostID: "colorblind-hosts").showing($0) }
        /// The closest pair, as `vision`'s least able viewer sees them on the window.
        func closest(_ drawn: [Color], _ vision: ColorVision) -> Double {
            let colors = drawn.map { srgb($0, over: Chrome.window) }
            var closest = Double.infinity
            for first in colors.indices {
                for second in colors.indices where second > first { closest = min(closest, vision.distance(colors[first], colors[second])) }
            }
            return closest
        }
        for vision in [ColorVision.redGreen, .blueYellow] {
            colors.vision = vision
            for theme in SidebarTheme.allCases {
                store.current = theme
                for tint in tints {
                    let name = "\(vision) \(theme) \((tint.choice ?? tint.automatic).rawValue)"
                    XCTAssertGreaterThanOrEqual(contrast(tint.foreground, on: Chrome.sidebar), 4.5, name)
                    XCTAssertGreaterThanOrEqual(contrast(tint.tabForeground, on: Chrome.window), 4.5, name)
                    XCTAssertGreaterThanOrEqual(contrast(tint.edge, on: Chrome.window), 3, name)
                }
                // The wash and mark colors keep about the generator's accent spacing; edges, held to 3:1 on the window,
                // somewhat less.
                XCTAssertGreaterThanOrEqual(closest(tints.map(\.color), vision), 0.09, "\(vision) \(theme) colors")
                XCTAssertGreaterThanOrEqual(closest(tints.map(\.edge), vision), 0.05, "\(vision) \(theme) edges")
            }
        }
        // The usual colors, at one lightness, look nearly the same to red-green viewers.
        colors.vision = .typical
        store.current = .dark
        XCTAssertLessThan(closest(tints.map(\.color), .redGreen), 0.02)
        // Changes: the app theme's colors normally; the scheme's in colorblind mode.
        var scheme = ChatTheme.standard
        scheme.red = .purple; scheme.green = .blue; scheme.yellow = .orange
        chat.current = scheme
        XCTAssertEqual(GitChangeBadge.color(.added), Chrome.palette.green)
        scheme.colorVision = .redGreen
        chat.current = scheme
        XCTAssertEqual(GitChangeBadge.color(.added), .blue)
        XCTAssertEqual(GitChangeBadge.color(.deleted), .purple)
        XCTAssertEqual(GitChangeBadge.color(.modified), .orange)
    }

    /// Every theme draws each role at one lightness and chroma for every host, so hosts differ only in hue: labels
    /// stay readable on the sidebar, the edge visible on the window, and a host keeps its hue across themes. The
    /// listed hues stay far enough apart to tell apart, and automatic hosts get the listed swatches.
    func testHostColorsAreEvenAndReadableInEveryTheme() {
        let store = SidebarThemeStore.shared, original = store.current
        defer { AppReplay.retire { store.current = original } }
        func rgb(_ color: Color, over ground: Color) -> [Double] {
            let fill = NSColor(color).usingColorSpace(.sRGB)!, base = NSColor(ground).usingColorSpace(.sRGB)!
            let a = fill.alphaComponent
            return [fill.redComponent * a + base.redComponent * (1 - a), fill.greenComponent * a + base.greenComponent * (1 - a),
                    fill.blueComponent * a + base.blueComponent * (1 - a)]
        }
        func luminance(_ rgb: [Double]) -> Double {
            let linear = rgb.map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
            return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
        }
        func contrast(_ color: Color, on ground: Color) -> Double {
            let pair = [luminance(rgb(color, over: ground)), luminance(rgb(ground, over: ground))].sorted()
            return (pair[1] + 0.05) / (pair[0] + 0.05)
        }
        // OKLCH lightness, chroma and hue in degrees, measured on the drawn color without its opacity.
        func oklch(_ color: Color) -> (lightness: Double, chroma: Double, hue: Double) {
            let linear = rgb(color, over: color).map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
            let lms = [0.4122214708 * linear[0] + 0.5363325363 * linear[1] + 0.0514459929 * linear[2],
                       0.2119034982 * linear[0] + 0.6806995451 * linear[1] + 0.1073969566 * linear[2],
                       0.0883024619 * linear[0] + 0.2817188376 * linear[1] + 0.6299787005 * linear[2]].map(cbrt)
            let lightness = 0.2104542553 * lms[0] + 0.7936177850 * lms[1] - 0.0040720468 * lms[2]
            let a = 1.9779984951 * lms[0] - 2.4285922050 * lms[1] + 0.4505937099 * lms[2]
            let b = 0.0259040371 * lms[0] + 0.7827717662 * lms[1] - 0.8086757660 * lms[2]
            return (lightness, hypot(a, b), (atan2(b, a) * 180 / .pi + 360).truncatingRemainder(dividingBy: 360))
        }
        let hues = HostColor.allCases.map { $0.hue * 360 }.sorted()
        let gaps = zip(hues, hues.dropFirst() + [hues[0] + 360]).map { $1 - $0 }
        XCTAssertGreaterThanOrEqual(gaps.min() ?? 0, 35, "Neighbouring host colors stay far enough apart to tell apart")
        let tints = (0..<72).map { HostTint(hostID: "light-palette-\($0)") }
            + HostColor.allCases.map { HostTint(hostID: "light-palette-0").showing($0) }
        let roles: [(String, (HostTint) -> Color)] = [("color", { $0.color }), ("edge", { $0.edge }), ("border", { $0.border }),
                                                      ("foreground", { $0.foreground }), ("tabForeground", { $0.tabForeground }),
                                                      ("tabControl", { $0.tabControl })]
        store.current = .dark
        let darkHues = tints.map { oklch($0.color).hue }
        for theme in SidebarTheme.allCases {
            store.current = theme
            // No hue is drawn lighter, darker or (clipped to sRGB) duller than the rest.
            for (role, draw) in roles {
                let drawn = tints.map { oklch(draw($0)) }
                for (part, values) in [("lightness", drawn.map(\.lightness)), ("chroma", drawn.map(\.chroma))] {
                    XCTAssertLessThan((values.max() ?? 0) - (values.min() ?? 0), 0.002, "\(theme) \(role) \(part) differs between hosts")
                }
            }
            for (tint, darkHue) in zip(tints, darkHues) {
                let name = (tint.choice ?? tint.automatic).rawValue
                let difference = abs(oklch(tint.color).hue - darkHue)
                XCTAssertLessThan(min(difference, 360 - difference), 3, "\(theme) \(name) changes color family between themes")
                XCTAssertGreaterThanOrEqual(contrast(tint.foreground, on: Chrome.sidebar), 4.5, "\(theme) \(name)")
                XCTAssertGreaterThanOrEqual(contrast(tint.tabForeground, on: Chrome.window), 4.5, "\(theme) \(name)")
                XCTAssertGreaterThanOrEqual(contrast(tint.edge, on: Chrome.window), 3, "\(theme) \(name)")
                // A pastel wash, never a gray band: the strip keeps a light window light.
                if !theme.isDark {
                    XCTAssertGreaterThan(luminance(rgb(tint.stripWash, over: Chrome.window)), 0.75, "\(theme) \(name)")
                }
            }
        }
        // Automatic colors are the listed swatches, spread across the list.
        for theme in [SidebarTheme.dark, .light] {
            store.current = theme
            for tint in tints.prefix(72) {
                XCTAssertEqual(NSColor(tint.color).usingColorSpace(.sRGB), NSColor(tint.showing(tint.automatic).color).usingColorSpace(.sRGB))
            }
        }
        XCTAssertGreaterThanOrEqual(Set(tints.prefix(72).map(\.automatic)).count, HostColor.allCases.count * 3 / 4)
    }

    func testLargeSidebarItemsPersistWithoutChangingContentFont() throws {
        let legacy = try JSONDecoder().decode(Preferences.self, from: Data("{\"fontSize\":16}".utf8))
        XCTAssertEqual(legacy.sidebarStyle, .icons, "The host picker's rows are the default")
        XCTAssertEqual(legacy.sidebarFontSize, 15.5, "Icons names follow the content font, half a point smaller")
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        var preferences = legacy
        preferences.largeSidebarItems = false
        try store.save(preferences)
        let restored = SettingsStore(file: file).values
        XCTAssertEqual(restored, preferences)
        XCTAssertEqual(restored.sidebarFontSize, 15, "Compact text follows the content font a point smaller")
        XCTAssertEqual(restored.fontSize, 16)
        preferences.largeSidebarItems = true
        try store.save(preferences)
        XCTAssertEqual(SettingsStore(file: file).values.sidebarFontSize, 17.5)
    }

    /// Only the current sidebar style is read; a removed switch or unknown style keeps the default.
    /// A chosen style and the separate branch setting round-trip.
    func testSidebarStyleIgnoresRemovedSwitchAndRoundTrips() throws {
        func decode(_ json: String) throws -> Preferences { try JSONDecoder().decode(Preferences.self, from: Data(json.utf8)) }
        XCTAssertEqual(try decode("{}").sidebarStyle, .icons, "The host picker's rows are the default")
        XCTAssertEqual(try decode(#"{"largeSidebarItems":false}"#).sidebarStyle, .icons, "The removed switch is ignored")
        XCTAssertEqual(try decode(#"{"largeSidebarItems":true}"#).sidebarStyle, .icons, "Large was the old default every save wrote")
        XCTAssertEqual(try decode(#"{"sidebarStyle":"large"}"#).sidebarStyle, .large)
        XCTAssertFalse(try decode(#"{"largeSidebarItems":true}"#).showGitBranches, "The removed switch is ignored")
        XCTAssertEqual(try decode(#"{"sidebarStyle":"icons","largeSidebarItems":false}"#).sidebarStyle, .icons)
        XCTAssertEqual(try decode(#"{"sidebarStyle":"unknown"}"#).sidebarStyle, .icons)
        var preferences = try decode("{}")
        preferences.sidebarStyle = .icons
        let json = String(decoding: try JSONEncoder().encode(preferences), as: UTF8.self)
        XCTAssertTrue(json.contains(#""sidebarStyle":"icons""#))
        XCTAssertFalse(json.contains("largeSidebarItems"), "One stored choice, not two")
        XCTAssertEqual(try decode(json), preferences)
        // The host picker's rows at the 14-point default: the sidebar font, a 25-point icon disc in a 33-point row
        // (22 and 30 at the 12.5 design base), rows 2 points apart.
        let metrics = preferences.sidebarMetrics
        XCTAssertTrue(metrics.icons)
        XCTAssertEqual(metrics.nameSize, 13.5)
        XCTAssertEqual(metrics.discSize, 25)
        XCTAssertEqual(metrics.rowHeight, 33)
        XCTAssertEqual(metrics.rowSpacing, 2)
        preferences.fontSize = 20
        XCTAssertEqual(preferences.sidebarMetrics.discSize, 35, "The disc grows with the font like the large tiles")
        preferences.largeSidebarItems = false
        XCTAssertEqual(preferences.sidebarStyle, .compact)
    }

    /// With Liquid Glass, the sidebar is AppKit's own sidebar glass, as in Finder and Mail, in a column flush with the
    /// window's edge: no inset beside it.
    func testGlassSidebarIsFlushWithTheWindowEdge() async throws {
        let (panel, inset) = try await glassSidebarBrightness(named: "system-sidebar") { root in
            guard #available(macOS 26, *) else { return }
            XCTAssertFalse(PresentationTestSupport.views(of: NSGlassEffectView.self, in: root, includingNestedMatches: true).isEmpty,
                           "The column draws AppKit's sidebar glass")
        }
        // Tahoe's own sidebar (macOS 26) is itself a floating inset panel; it is flush from macOS 27.
        guard #available(macOS 27, *) else { return }
        XCTAssertEqual(panel, inset, accuracy: 0.02, "The glass reaches the window's edge (\(panel) vs \(inset) at the edge)")
    }

    /// A two-space glass sidebar's brightness halfway down: mid-column, and halfway into where an inset would be.
    private func glassSidebarBrightness(named name: String,
                                        inspect: (NSView) throws -> Void = { _ in }) async throws -> (panel: CGFloat, inset: CGFloat) {
        try XCTSkipUnless(LiquidGlassStore.supported, "Liquid Glass needs macOS 26")
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let workspace = controller.workspace
        workspace.newLocalSpace()
        workspace.newLocalSpace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 600),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        let originalGlass = LiquidGlassStore.shared.enabled
        defer { LiquidGlassStore.shared.enabled = originalGlass }
        LiquidGlassStore.shared.enabled = true
        // The sidebar matches a scheme of the app's side (`SidebarFill`); a light scheme under the dark app leaves it
        // AppKit's glass, which this measures.
        let originalScheme = ChatThemeStore.shared.current
        defer { ChatThemeStore.shared.current = originalScheme }
        var light = originalScheme; light.isDark = false
        ChatThemeStore.shared.current = light
        let root = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings, controller: controller))
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { window.orderOut(nil); window.contentView = nil; window.close() }
        controller.settings.values.spaceOrder = .flat
        try await TestSupport.eventually {
            root.layoutSubtreeIfNeeded()
            return PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                .filter { if case .space = $0.configuration.item { return true }; return false }.count == 2
        }
        try await Task.sleep(for: .milliseconds(InterfaceMotion.viewDuration * 1000 + 100))
        try inspect(root)
        let bitmap = try await PresentationTestSupport.capture(window, named: name, in: "sidebar-validation").bitmap
        func brightness(x: Int) throws -> CGFloat {
            let color = try XCTUnwrap(bitmap.colorAt(x: x, y: bitmap.pixelsHigh / 2)?.usingColorSpace(.deviceRGB))
            return (color.redComponent + color.greenComponent + color.blueComponent) / 3
        }
        let scale = CGFloat(bitmap.pixelsWide) / root.bounds.width
        return (try brightness(x: bitmap.pixelsWide / 2), try brightness(x: Int(SpaceSidebar.glassInset / 2 * scale)))
    }

    /// The icons style draws spaces as the host picker does, in both orders, flat and glass alike: its rows (30 points at
    /// the 12.5 design base) 2 points apart, each led by its host's icon, and tree groups without the indent and rule of the other styles.
    func testIconsSidebarMatchesHostPickerRows() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let workspace = controller.workspace
        workspace.newLocalSpace()
        workspace.renameSpace(try XCTUnwrap(workspace.selectedSpace), to: "local")
        workspace.newLocalSpace()
        workspace.renameSpace(try XCTUnwrap(workspace.selectedSpace), to: "notes")
        var remote = Space(name: "remote", directory: "/tmp")
        let shell = SSHShell(destination: "admin@fixture")
        remote.panes[0].tabs[0].machine = .ssh(shell)
        let terminal = remote.tabs[0].id, generation = System.uuid()
        workspace.hosts.begin(terminal, generation: generation, destination: shell.destination)
        let greeting = SSHGreeting(version: 1, host: "fixture", boot: "test", uid: 501, home: "/tmp", capabilities: [])
        workspace.hosts.update(terminal, generation: generation, destination: shell.destination, greeting: greeting, state: .connected)
        remote.hostID = .authenticated("fixture", uid: 501)
        workspace.spaces.append(remote)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 600),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        let root = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings, controller: controller))
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        let originalGlass = LiquidGlassStore.shared.enabled
        defer { AppReplay.retire { LiquidGlassStore.shared.enabled = originalGlass } }
        func rows() -> [CGRect] {
            PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                .filter { if case .space = $0.configuration.item { return true }; return false }
                .map { $0.convert($0.bounds, to: root) }.sorted { $0.minY < $1.minY }
        }
        for glass in [false] + (LiquidGlassStore.supported ? [true] : []) {
            LiquidGlassStore.shared.enabled = glass
            var flatStart: CGFloat?
            for order: SpaceOrder in [.flat, .tree] {
                controller.settings.values.spaceOrder = order
                controller.settings.values.sidebarStyle = .icons
                var diagnostic = ""
                try await TestSupport.eventually(diagnostic: diagnostic) {
                    root.layoutSubtreeIfNeeded()
                    let frames = rows()
                    diagnostic = "glass=\(glass), order=\(order), rows=\(frames)"
                    let height = controller.settings.values.sidebarMetrics.rowHeight
                    return frames.count == 3 && frames.allSatisfy { abs($0.height - height) < 1 }
                }
                let frames = rows()
                // The two local spaces are neighbours in either order: one row apart, 2 points between them.
                let local = frames.filter { frame in frames.contains { $0 != frame && abs($0.minX - frame.minX) < 1 } }
                XCTAssertTrue(zip(local, local.dropFirst()).contains { abs($1.minY - $0.maxY - 2) < 1 },
                              "Rows 2 points apart: \(diagnostic)")
                if order == .flat { flatStart = frames.first?.minX }
                else if let flatStart {
                    for frame in frames {
                        XCTAssertEqual(frame.minX, flatStart, accuracy: 0.5, "Tree rows keep the flat inset, without a rule: \(diagnostic)")
                    }
                }
                _ = try await PresentationTestSupport.capture(window, named: "icons-sidebar-\(glass ? "glass" : "flat")-\(order.rawValue)",
                                                              in: "sidebar-validation")
            }
        }
        // Host icons grow with the font in every style: captured at a large size for review.
        controller.settings.values.fontSize = 20
        defer { AppReplay.retire { controller.settings.values.fontSize = Preferences().fontSize } }
        for style in SidebarStyle.allCases {
            controller.settings.values.sidebarStyle = style
            for order: SpaceOrder in [.flat, .tree] {
                controller.settings.values.spaceOrder = order
                let rowHeight = controller.settings.values.sidebarMetrics.rowHeight
                try await TestSupport.eventually {
                    root.layoutSubtreeIfNeeded()
                    let frames = rows()
                    return frames.count == 3 && frames.allSatisfy { $0.height >= rowHeight - 1 }
                }
                _ = try await PresentationTestSupport.capture(window, named: "host-icons-20-\(style.rawValue)-\(order.rawValue)",
                                                              in: "sidebar-validation")
            }
        }
    }

    func testLargeSidebarRowsResizeLiveInBothLayouts() async throws {
        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let controller = AppDelegate(settings: SettingsStore(file: directory.appendingPathComponent("settings.json")))
        let workspace = controller.workspace
        workspace.newLocalSpace()
        workspace.renameSpace(try XCTUnwrap(workspace.selectedSpace), to: "local")
        var remote = Space(name: "remote", directory: "/tmp")
        let shell = SSHShell(destination: "admin@fixture")
        remote.panes[0].tabs[0].machine = .ssh(shell)
        let terminal = remote.tabs[0].id, generation = System.uuid()
        workspace.hosts.begin(terminal, generation: generation, destination: shell.destination)
        let greeting = SSHGreeting(version: 1, host: "fixture", boot: "test", uid: 501, home: "/tmp", capabilities: [])
        workspace.hosts.update(terminal, generation: generation, destination: shell.destination, greeting: greeting, state: .connected)
        remote.hostID = .authenticated("fixture", uid: 501)
        workspace.spaces.append(remote)
        let pending = TerminalRuntime.shared.chat.session(for: terminal)
        pending.approvals = [PendingApproval(key: "sidebar-size", operation: "Run tests?") { _ in }]
        defer { AppReplay.retire { TerminalRuntime.shared.chat.close(terminal) } }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 300, height: 740),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.appearance = NSAppearance(named: .darkAqua)
        let root = NSHostingView(rootView: SpaceSidebar(workspace: workspace, settings: controller.settings, controller: controller))
        window.contentView = root
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        let originalGlass = LiquidGlassStore.shared.enabled
        defer { AppReplay.retire { LiquidGlassStore.shared.enabled = originalGlass } }
        // New Space is "+ space" and "+ local" under the list in either order, as tall as the glass track (28 points at
        // the 12.5 design base).
        let trackHeight = StripTab.glassTrackHeight(AppTypography(contentSize: controller.settings.values.fontSize))
        for glass in [false] + (LiquidGlassStore.supported ? [true] : []) {
            LiquidGlassStore.shared.enabled = glass
            for order: SpaceOrder in [.flat, .tree] {
                controller.settings.values.spaceOrder = order
                for large in [false, true, false] {
                    controller.settings.values.largeSidebarItems = large
                    // Large's cards are one height in either order: the host sits in their details line. Heights follow
                    // the content size (21 and 58 points at the 12.5 design base).
                    let metrics = controller.settings.values.sidebarMetrics(glass: glass)
                    let heights = [metrics.rowHeight, metrics.rowHeight]
                    var layoutDiagnostic = ""
                    try await TestSupport.eventually(diagnostic: layoutDiagnostic) {
                        let rows = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                            .filter { if case .space = $0.configuration.item { return true }; return false }
                        layoutDiagnostic = "glass=\(glass), order=\(order), large=\(large), rows=\(rows.map { $0.bounds.height })"
                            + ", buttons=\(PresentationTestSupport.views(of: NewSpaceNativeButton.self, in: root).map { $0.bounds.height })"
                        guard rows.count == 2 && zip(rows.map { $0.bounds.height }.sorted(), heights).allSatisfy({ abs($0 - $1) < 1 }) else { return false }
                        if large {
                            let buttons = PresentationTestSupport.views(of: NewSpaceNativeButton.self, in: root)
                                .filter { !$0.isHiddenOrHasHiddenAncestor }
                                // A chip's + shows only under the pointer (headingPlus), wherever the pointer rests, and
                                // is smaller than the list's.
                                .filter { abs($0.bounds.height - trackHeight) < 1 }
                            guard buttons.count == 2, Set(buttons.map { $0.accessibilityIdentifier() })
                                    == ["sidebar-new-space", "host-new-space-local"] else { return false }
                            if order == .tree {
                                let hosts = PresentationTestSupport.views(of: HostSecondaryClickView.self, in: root)
                                    .filter { !$0.isHiddenOrHasHiddenAncestor && abs($0.bounds.height - metrics.headerHeight) < 1 }
                                guard hosts.count == 2 else { return false }
                            }
                        }
                        return true
                    }
                    if large {
                        let localTerminal = try XCTUnwrap(workspace.spaces.first?.tabs.first?.surfaceIDs.first)
                        for connecting in [true, false] {
                            if connecting { workspace.hostMoveMotion.connecting.insert(localTerminal) }
                            else { workspace.hostMoveMotion.connecting.remove(localTerminal) }
                            // Let the spinner mount/unmount before checking its layout.
                            try await Task.sleep(for: .milliseconds(100))
                            let rows = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                                .filter { if case .space = $0.configuration.item { return true }; return false }
                            XCTAssertEqual(rows.count, 2)
                            XCTAssertTrue(zip(rows.map { $0.bounds.height }.sorted(), heights).allSatisfy { abs($0 - $1) < 1 },
                                          "Loading must use the same status slot without resizing \(order) tiles")
                            if connecting {
                                _ = try await PresentationTestSupport.capture(window, named: "large-sidebar-loading-" + order.rawValue, in: "sidebar-validation")
                            }
                        }
                        let snapshot = try await PresentationTestSupport.capture(window, named: "large-sidebar-\(glass ? "glass" : "flat")-" + order.rawValue, in: "sidebar-validation")
                        if order == .tree { XCTAssertTrue(try snapshot.text().contains("LOCAL"), "The local host's chip") }
                        if order == .flat {
                            XCTAssertTrue(try snapshot.text().lowercased().contains("fixture"), "The remote card names its host")
                            for width: CGFloat in [264, 220, 200] {
                                window.setContentSize(NSSize(width: width, height: 740))
                                var frames: [NSRect] = []
                                try await TestSupport.eventually(diagnostic: "New-space buttons at \(width): \(frames)") {
                                    root.layoutSubtreeIfNeeded()
                                    let buttons = PresentationTestSupport.views(of: NewSpaceNativeButton.self, in: root)
                                        .filter { !$0.isHiddenOrHasHiddenAncestor }
                                    frames = buttons.map { $0.convert($0.bounds, to: root) }.sorted { $0.minX < $1.minX }
                                    let cards = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                                        .filter { if case .space = $0.configuration.item { return true }; return false }
                                        .map { $0.convert($0.bounds, to: root) }
                                    guard buttons.count == 2, let card = cards.first else { return false }
                                    // "+ space" and "+ local" on one row, splitting the cards' width between them.
                                    return frames.allSatisfy { abs($0.height - trackHeight) < 1 } && abs(frames[0].midY - frames[1].midY) < 1
                                        && abs(frames[0].width - frames[1].width) < 1
                                        && abs(frames[0].minX - card.minX) < 1 && abs(frames[1].maxX - card.maxX) < 1
                                }
                                _ = try await PresentationTestSupport.capture(window, named: "large-sidebar-flat-\(Int(width))", in: "sidebar-validation")
                            }
                            window.setContentSize(NSSize(width: 300, height: 740))
                        } else {
                            workspace.selectSpace(remote.id)
                            try await Task.sleep(for: .milliseconds(300))
                            _ = try await PresentationTestSupport.capture(window, named: "large-sidebar-\(glass ? "glass" : "flat")-tree-remote-selected", in: "sidebar-validation")
                        }
                    } else {
                        _ = try await PresentationTestSupport.capture(window, named: "small-sidebar-" + order.rawValue, in: "sidebar-validation")
                    }
                }
            }
        }
    }

    func testOutputWindowDefaultOffAndPersistExplicitChoice() throws {
        XCTAssertFalse(Preferences().outputWindow)
        XCTAssertFalse(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).outputWindow)
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("settings.json"), store = SettingsStore(file: file)
        var preferences = Preferences()
        preferences.outputWindow = true
        try store.save(preferences)
        XCTAssertTrue(SettingsStore(file: file).values.outputWindow)
        try store.save(Preferences())
        XCTAssertFalse(SettingsStore(file: file).values.outputWindow)
    }

    func testModelSlidersDefaultOffAndPersistExplicitChoice() throws {
        XCTAssertFalse(Preferences().modelTracks)
        XCTAssertFalse(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).modelTracks)
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("settings.json"), store = SettingsStore(file: file)
        var preferences = Preferences()
        preferences.modelTracks = true
        try store.save(preferences)
        XCTAssertTrue(SettingsStore(file: file).values.modelTracks)
    }

    /// The settings each helper takes (AppHelper.Settings: Low Power Mode as local.power, Slow connection mode as
    /// local.output; upstream's HelperOutputWindowTests testFeatureIsOffByDefaultAndNamedOnlyWithTheSwitch): off by
    /// default, so a helper that starts hears nothing of them and recorded sessions are unchanged; then each change
    /// alone, back to off too.
    func testHelperSettingsAreSaidOnlyOffTheirDefaultThenOnEveryChange() {
        let off = AppHelper.Settings()
        XCTAssertEqual(off, AppHelper.Settings(lowPower: false, outputWindow: false))
        XCTAssertEqual(AppHelper.telling(off, off), [], "a helper started with the defaults hears nothing")
        let window = AppHelper.Settings(outputWindow: true)
        XCTAssertEqual(AppHelper.telling(off, window), [.local(.output(Api.LocalOutputParams(window: true)))])
        let both = AppHelper.Settings(lowPower: true, outputWindow: true)
        XCTAssertEqual(AppHelper.telling(window, both), [.local(.power(Api.LocalPowerParams(enabled: true)))])
        XCTAssertEqual(AppHelper.telling(both, both), [])
        XCTAssertEqual(AppHelper.telling(both, off), [.local(.power(Api.LocalPowerParams(enabled: false))), .local(.output(Api.LocalOutputParams(window: false)))])
    }

    /// mosh.md "Server over server": the saved idle-session choice reaches a newly launched helper, including
    /// removing an inherited value when unset. Exercise the actual Settings menu and reload the saved file; the
    /// real window and compositor screenshots also expose its restart note without touching account preferences.
    func testMoshServerNetworkTimeoutSettingGoesToTheHelperLaunchEnvironment() async throws {
        XCTAssertNil(Preferences().moshServerNetworkTimeout)
        var preferences = Preferences()
        preferences.moshServerNetworkTimeout = 3600
        let saved = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences))
        XCTAssertEqual(saved.moshServerNetworkTimeout, 3600)
        var environment = ["MOSH_SERVER_NETWORK_TMOUT": "5", "PATH": "/usr/bin"]
        AppHelper.launchEnvironment(&environment, AppHelper.Settings(moshServerNetworkTimeout: saved.moshServerNetworkTimeout))
        XCTAssertEqual(environment, ["MOSH_SERVER_NETWORK_TMOUT": "3600", "PATH": "/usr/bin"])
        guard environment["MOSH_SERVER_NETWORK_TMOUT"] == "3600" else { return }
        AppHelper.launchEnvironment(&environment, AppHelper.Settings())
        XCTAssertEqual(environment, ["PATH": "/usr/bin"])

        try DesktopTestSupport.requireUnlocked()
        AppFont.register()
        let restoreRuntime = TestSupport.preserveRuntime()
        let helperSettings = AppHelper.currentSettings, hostColorPersistence = HostColorStore.shared.persist
        defer { AppReplay.retire {
            restoreRuntime()
            AppHelper.set { $0 = helperSettings }
            HostColorStore.shared.persist = hostColorPersistence
        } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json"), store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        let controller = AppDelegate(settings: store)
        let existing = Set(NSApp.windows.map(\.windowNumber))
        controller.showSettings()
        let window = try XCTUnwrap(NSApp.windows.first { !existing.contains($0.windowNumber) && $0.title == "Settings" })
        defer { AppReplay.retire { window.close(); window.contentView = nil }; withExtendedLifetime(controller) {} }
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        let root = try XCTUnwrap(window.contentView)
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames(label: "Features", in: window).isEmpty }
        let features = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(label: "Features", in: window).first)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: features.midX, y: features.midY))
        _ = try await PresentationTestSupport.capture(window, named: "features-before-options", in: "settings-validation")
        // SwiftUI inherits the card identifier; identify its Options button by label within that card.
        try await TestSupport.eventually { !PresentationTestSupport.accessibilityFrames("settings-remote-helper", label: "Options", in: window).isEmpty }
        let fold = try XCTUnwrap(PresentationTestSupport.accessibilityFrames("settings-remote-helper", label: "Options", in: window).first)
        try await PresentationTestSupport.hoverAndClick(window, at: NSPoint(x: fold.midX, y: fold.midY))
        _ = try await PresentationTestSupport.capture(window, named: "remote-helper-options", in: "settings-validation")
        var popup: NSPopUpButton?
        try await TestSupport.eventually {
            root.layoutSubtreeIfNeeded()
            popup = PresentationTestSupport.views(of: NSPopUpButton.self, in: root).first {
                $0.accessibilityIdentifier() == "settings-dropdown-Idle UDP session"
            }
            if popup == nil { print("Timeout popup lookup:", PresentationTestSupport.views(of: NSPopUpButton.self, in: root).map { ($0.titleOfSelectedItem ?? "nil", $0.accessibilityIdentifier() ?? "nil") }) }
            return popup != nil
        }
        let menu = try XCTUnwrap(popup)
        menu.scrollToVisible(menu.bounds.insetBy(dx: 0, dy: -70))
        let initial = try await PresentationTestSupport.capture(window, named: "idle-udp-default", in: "settings-validation")
        XCTAssertTrue(try initial.reads(["Idle UDP session"]))
        XCTAssertTrue(try initial.reads(["after restart"]))
        XCTAssertEqual(menu.titleOfSelectedItem, "24 hours")
        for (title, seconds) in [("1 hour", 3600 as Int?), ("8 hours", 28800), ("24 hours", nil), ("7 days", 604800)] {
            menu.selectItem(withTitle: title)
            menu.sendAction(menu.action, to: menu.target)
            try await TestSupport.eventually { store.values.moshServerNetworkTimeout == seconds }
            let reloaded = SettingsStore(file: file)
            XCTAssertEqual(reloaded.values.moshServerNetworkTimeout, seconds, "The visible choice survives reopening Settings")
            XCTAssertEqual(AppHelper.currentSettings.moshServerNetworkTimeout, seconds, "The app forwards saved settings to newly started helpers")
            var launch = ["MOSH_SERVER_NETWORK_TMOUT": "5", "PATH": "/usr/bin"]
            AppHelper.launchEnvironment(&launch, AppHelper.currentSettings)
            XCTAssertEqual(launch["MOSH_SERVER_NETWORK_TMOUT"], seconds.map(String.init))
            XCTAssertEqual(launch["PATH"], "/usr/bin")
            menu.scrollToVisible(menu.bounds.insetBy(dx: 0, dy: -70))
            _ = try await PresentationTestSupport.capture(window, named: "idle-udp-" + title.replacingOccurrences(of: " ", with: "-"), in: "settings-validation")
        }
    }

    /// The icons style grouped by host puts the host's disc in its group's heading: rows keep their height and lead
    /// with a 16-point activity column (at 14), the heading grows to hold the disc, and Liquid Glass's nesting keeps
    /// all of it. The host picker's icons metrics keep the disc on every row.
    func testIconsTreeMetricsPutHostDiscInHeading() throws {
        let icons = SidebarMetrics.icons(contentSize: 14)
        XCTAssertFalse(icons.hostInHeader)
        let headed = icons.hostInHeaders(contentSize: 14)
        XCTAssertTrue(headed.hostInHeader)
        XCTAssertEqual(headed.rowHeight, icons.rowHeight)
        XCTAssertEqual(headed.groupSpacing, icons.groupSpacing)
        XCTAssertEqual(headed.markColumn, 16)
        XCTAssertEqual(headed.headerHeight, icons.discSize + 7)
        XCTAssertEqual(headed.shortcutSize, 11.5)
        XCTAssertEqual(headed.shortcutOpacity, 0.5)
        XCTAssertEqual(SidebarMetrics.compact(contentSize: 14).shortcutOpacity, 0.7)
        let nested = headed.nested(cornerRadius: 9)
        XCTAssertTrue(nested.hostInHeader)
        XCTAssertEqual(nested.markColumn, headed.markColumn)
        XCTAssertEqual(nested.rowHeight, headed.rowHeight)
    }

    func testDiagnosticsDefaultOffAndPersistExplicitChoice() throws {
        XCTAssertFalse(Preferences().enableDiagnostics)
        XCTAssertFalse(try JSONDecoder().decode(Preferences.self, from: Data("{}".utf8)).enableDiagnostics)
        let root = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: root) } }
        let file = root.appendingPathComponent("settings.json"), store = SettingsStore(file: root.appendingPathComponent("settings.json"))
        var preferences = Preferences()
        preferences.enableDiagnostics = true
        try store.save(preferences)
        XCTAssertTrue(SettingsStore(file: file).values.enableDiagnostics)
        try store.save(Preferences())
        XCTAssertFalse(SettingsStore(file: file).values.enableDiagnostics)
    }

    func testFullscreenSidebarButtonRefreshesWithoutRecreation() async throws {
        // The flat button's theme fills; on Liquid Glass the button is a glass circle instead.
        let app = try await TmuxWalkthrough(liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        let originalTheme = SidebarThemeStore.shared.current
        defer { AppReplay.retire { SidebarThemeStore.shared.current = originalTheme } }
        app.controller.windowState.isFullScreen = true
        let root = try XCTUnwrap(app.window.contentView)
        try await TestSupport.eventually {
            !PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).isEmpty
        }
        let reveal = try XCTUnwrap(PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first)
        let originalGlass = LiquidGlassStore.shared.enabled
        defer { AppReplay.retire { LiquidGlassStore.shared.enabled = originalGlass } }
        for glass in [false] + (LiquidGlassStore.supported ? [true] : []) {
            LiquidGlassStore.shared.enabled = glass
            for theme: SidebarTheme in [.dark, .light, .nautical, .dark, .light] {
                app.controller.settings.values.appTheme = AppTheme(rawValue: theme.rawValue)!
                let palette = SidebarPalette(theme: theme)
                try await TestSupport.eventually {
                    reveal.button.contentTintColor == NSColor(palette.ink) &&
                    reveal.button.layer?.backgroundColor == (reveal.pinned || reveal.glass ? NSColor.clear : NSColor(palette.window).withAlphaComponent(0.95)).cgColor &&
                    reveal.button.layer?.borderColor == (glass ? NSColor.clear : NSColor(palette.border)).cgColor &&
                    reveal.button.appearance?.name == (palette.isDark ? .darkAqua : .aqua)
                }
                XCTAssertTrue(PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first === reveal)
            }
        }
    }

    func testFullscreenRevealHostMarkFollowsTheTextSize() async throws {
        // One tab, a second space and the sidebar hidden: in full screen the edge reveal shows the Mac's mark where a
        // strip would lead with it. It sits over the content, outside its environment, yet takes the text size.
        let app = try await TmuxWalkthrough(server: false, liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        app.workspace.newLocalSpace()
        app.controller.settings.values.fontSize = 18
        app.controller.windowState.sidebarVisibilityOverride = false
        app.controller.windowState.isFullScreen = true
        let root = try XCTUnwrap(app.window.contentView)
        try await TestSupport.eventually {
            !PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).isEmpty
        }
        let reveal = try XCTUnwrap(PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first)
        reveal.updatePointer(at: NSPoint(x: 2, y: 200))
        let expected = StripHostMark.size(AppTypography(contentSize: 18))
        XCTAssertNotEqual(expected, StripHostMark.size(AppTypography()), "the setting must change the mark's size")
        try await TestSupport.eventually(diagnostic: "marks \(PresentationTestSupport.accessibilityFrames("strip-host", in: app.window))") {
            PresentationTestSupport.accessibilityFrames("strip-host", in: app.window).contains {
                abs($0.width - expected.width) < 0.5 && abs($0.height - expected.height) < 0.5
            }
        }
    }

    func testStripTabHoverCardsFollowTheTextSize() async throws {
        // A tab's hover card in the strip takes the tab titles' size, as the sidebar's cards take its rows'.
        let app = try await TmuxWalkthrough(server: false, liquidGlass: false); defer { await AppReplay.retire { await app.close() } }
        app.workspace.newTab()
        // The tab is the server's before the sizes are read: a test ending first never sends its create.
        let added = try XCTUnwrap(app.workspace.activeTab).id
        try await TestSupport.eventually { app.workspace.current?.tabs.count == 2 && app.runtime.views[added]?.surface != nil }
        let root = try XCTUnwrap(app.window.contentView)
        for size: CGFloat in [14, 18] {
            app.controller.settings.values.fontSize = size
            let expected = AppTypography(contentSize: size).tabSize
            var sizes: [CGFloat] = []
            try await TestSupport.eventually(diagnostic: "size \(size): strip tabs' hover sizes \(sizes)") {
                root.layoutSubtreeIfNeeded()
                sizes = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                    .filter { $0.configuration.edge == .horizontal && $0.configuration.spaceHover != nil }
                    .map(\.configuration.hoverFontSize)
                return sizes.count >= 2 && sizes.allSatisfy { $0 == expected }
            }
        }
    }

    /// A remote tab alone in full screen: the edge reveal's host mark sits where the two-tab strip puts it, its picker
    /// is the strip mark's size, and the floating mode switch rides the mark's row at the strip's trailing inset, at
    /// every text size.
    func testSingleTabHostMarkPickerAndSwitchMatchTheTwoTabStrip() async throws {
        let iterations: [CGFloat] = [12.5, 18]
        for size in iterations {
            try await AppReplay.lifetime(size == iterations.last) {
            let app = try await TmuxWalkthrough(server: false, liquidGlass: false)
            defer { await AppReplay.retire { await app.close() } }
            app.controller.settings.values.fontSize = size
            app.controller.windowState.sidebarVisibilityOverride = false
            app.controller.windowState.isFullScreen = true
            let tab = try XCTUnwrap(app.workspace.activeTab)
            let generation = System.uuid()
            app.workspace.hosts.begin(tab.focusedSurfaceID, generation: generation, destination: "mark-fixture")
            app.workspace.hosts.update(tab.focusedSurfaceID, generation: generation, destination: "mark-fixture",
                                       greeting: SSHGreeting(version: 1, host: "mark-fixture", boot: "boot", uid: 501,
                                                             home: "/tmp", capabilities: []), state: .connected)
            let root = try XCTUnwrap(app.window.contentView)
            try await TestSupport.eventually {
                !PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).isEmpty
                    && !PresentationTestSupport.views(of: FloatingSwitchRevealView.self, in: root).isEmpty
            }
            let reveal = try XCTUnwrap(PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first)
            reveal.updatePointer(at: NSPoint(x: 2, y: 200))
            // The switch hides over the terminal as the sidebar button does; the trailing edge shows it for the capture.
            let switchReveal = try XCTUnwrap(PresentationTestSupport.views(of: FloatingSwitchRevealView.self, in: root).first)
            switchReveal.updatePointer(at: NSPoint(x: switchReveal.bounds.width - 2, y: 200))
            let mark = StripHostMark.size(AppTypography(contentSize: size))
            let alone = try await chrome(in: app.window, mark: mark, label: "one tab at \(size)")
            app.workspace.newTab()
            try await TestSupport.eventually { app.workspace.current?.activePane?.tabs.count == 2 }
            let strip = try await chrome(in: app.window, mark: mark, label: "two tabs at \(size)")
            XCTAssertEqual(alone.mark.minX, strip.mark.minX, accuracy: 0.5, "mark x at \(size)")
            XCTAssertEqual(alone.mark.midY, strip.mark.midY, accuracy: 0.5, "mark y at \(size)")
            XCTAssertEqual(alone.mark.width, strip.mark.width, accuracy: 0.5, "mark size at \(size)")
            XCTAssertEqual(alone.picker.width, strip.picker.width, accuracy: 0.5, "picker width at \(size)")
            XCTAssertEqual(alone.picker.height, strip.picker.height, accuracy: 0.5, "picker height at \(size)")
            XCTAssertEqual(alone.modeSwitch.midY, alone.mark.midY, accuracy: 1, "switch row at \(size)")
            XCTAssertEqual(strip.modeSwitch.midY, strip.mark.midY, accuracy: 1, "the strip's switch row at \(size)")
            let width = try XCTUnwrap(app.window.contentView).bounds.width
            XCTAssertEqual(alone.modeSwitch.maxX, width - Chrome.stripInset, accuracy: 1, "switch edge at \(size)")
        }
        }
    }

    /// The host mark's frame once it has scaled in to `mark`, its picker's size once clicked (then closed) and the mode
    /// switch's frame.
    private func chrome(in window: NSWindow, mark size: CGSize, label: String) async throws
        -> (mark: NSRect, picker: NSSize, modeSwitch: NSRect) {
        var mark = NSRect.zero, modeSwitch = NSRect.zero
        var seen = ""
        try await TestSupport.eventually(diagnostic: "\(label): marks and switches \(seen)") {
            window.contentView?.layoutSubtreeIfNeeded()
            let marks = PresentationTestSupport.accessibilityFrames("strip-host", in: window)
            let switches = PresentationTestSupport.accessibilityFrames("chat-mode-switch", in: window)
            seen = "\(marks) \(switches)"
            guard let found = marks.first(where: { abs($0.width - size.width) < 0.1 }), let control = switches.first
            else { return false }
            (mark, modeSwitch) = (found, control)
            return true
        }
        _ = try await PresentationTestSupport.capture(window, named: label, in: "host-mark-alignment")
        try PresentationTestSupport.click(window, at: NSPoint(x: mark.midX, y: mark.midY))
        var picker = NSSize.zero
        try await TestSupport.eventually(diagnostic: "\(label): no picker") {
            for other in NSApp.windows where other !== window {
                if let frame = PresentationTestSupport.accessibilityFrames("strip-space-picker", in: other).first {
                    picker = frame.size
                    return true
                }
            }
            return false
        }
        for other in NSApp.windows where other !== window && other.isVisible { other.orderOut(nil) }
        print("host-mark-alignment \(label): mark \(mark) picker \(picker) switch \(modeSwitch)")
        return (mark, picker, modeSwitch)
    }

    func testSidebarHeaderAlignsWithTabsAndFullscreenToggle() async throws {
        let app = try await TmuxWalkthrough()
        defer { await AppReplay.retire { await app.close() } }
        app.controller.settings.values = Preferences()
        app.controller.settings.values.hideSingleSpace = false
        let root = try XCTUnwrap(app.window.contentView)
        app.window.delegate = app.controller
        func setFullScreen(_ enabled: Bool) async throws {
            guard app.window.styleMask.contains(.fullScreen) != enabled else { return }
            let finished = expectation(description: enabled ? "Enter full screen" : "Exit full screen")
            let name = enabled ? NSWindow.didEnterFullScreenNotification : NSWindow.didExitFullScreenNotification
            let observer = NotificationCenter.default.addObserver(forName: name, object: app.window, queue: .main) { _ in finished.fulfill() }
            defer { NotificationCenter.default.removeObserver(observer) }
            app.window.collectionBehavior.insert(.fullScreenPrimary)
            NSApp.setActivationPolicy(.regular)
            app.window.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true)
            app.window.toggleFullScreen(nil)
            await fulfillment(of: [finished], timeout: 10)
            try await TestSupport.eventually { app.controller.windowState.isFullScreen == enabled }
        }
        let originalGlass = LiquidGlassStore.shared.enabled
        defer { AppReplay.retire { LiquidGlassStore.shared.enabled = originalGlass } }
        // Full screen hides a lone tab's strip, so every backend has a second tab; splitting moves it beside its pane.
        app.workspace.newTab()
        try await TestSupport.eventually { app.workspace.current?.activePane?.tabs.count == 2 }
        for backend in ["native", "split", "tmux", "tmux-split"] {
            if backend == "split" {
                // Stacked, so the lower pane's strip is outside the title row.
                app.workspace.split(.rows)
                try await TestSupport.eventually { app.workspace.current?.panes.count == 2 }
            }
            if backend == "tmux" {
                try await app.attach(); try await app.ready()
                app.workspace.newTab()
                try await TestSupport.eventually { app.workspace.current?.windows.count == 2 }
                try await app.ready()
                try await Task.sleep(for: .seconds(InterfaceMotion.viewDuration + 0.05))
            }
            if backend == "tmux-split" {
                // Each window group gets its own shorter strip, whose capsule stays level with a lone strip's track.
                XCTAssertTrue(app.workspace.applyLayout(.columns))
                try await TestSupport.eventually { app.workspace.current?.windowPresentation?.groups.count == 2 }
                try await Task.sleep(for: .seconds(InterfaceMotion.viewDuration + 0.05))
            }
            for glass in [false] + (LiquidGlassStore.supported ? [true] : []) {
                LiquidGlassStore.shared.enabled = glass
            for fullScreen in [false, true] {
                try await setFullScreen(fullScreen)
                // Hiding the sidebar must not drop the tabs out of the title row.
                for sidebar in [true, false] {
                    app.controller.windowState.sidebarVisibilityOverride = sidebar
                    for size in [12.5, 20.0] {
                        app.controller.settings.values.fontSize = size
                        for large in [false, true] {
                            app.controller.settings.values.largeSidebarItems = large
                            // Native and tmux share one row: flat chrome's 30-point strip, or glass's 38-point row, in a
                            // window and full screen alike.
                            let height = AppTypography(contentSize: size).expanded(glass ? 38 : 30)
                            try await TestSupport.eventually {
                                root.layoutSubtreeIfNeeded()
                                let reveal = PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first
                                return fullScreen ? reveal?.rowHeight == height : reveal == nil
                            }
                            let split = try XCTUnwrap(PresentationTestSupport.views(of: TerminalSplitView.self, in: root).first(where: \.sidebar))
                            try await TestSupport.eventually { split.sidebarHidden == !sidebar && !split.sidebarAnimating }
                            let frame = root.convert(split.bounds, from: split)
                            let top = root.isFlipped ? frame.minY : root.bounds.height - frame.maxY
                            let tabRow = try XCTUnwrap(PresentationTestSupport.views(of: ReorderTrackingView.self, in: root).first {
                                if backend == "native" { return $0.configuration.item == .tab(app.workspace.activeTab!.id) }
                            if backend == "split" {
                                let space = app.workspace.current!
                                return $0.configuration.item == .tab(space.panes.first { $0.id == space.layout.paneIDs.first }!.selected)
                            }
                                return $0.configuration.item == .window(app.workspace.current!.activeWindow!.id)
                            })
                            let tabFrame = root.convert(tabRow.bounds, from: tabRow)
                            let tabCenter = root.isFlipped ? tabFrame.midY : root.bounds.height - tabFrame.midY
                            let context = "glass=\(glass), \(backend), \(size), large=\(large), fullscreen=\(fullScreen), sidebar=\(sidebar)"
                            XCTAssertEqual(tabCenter, top + height / 2, accuracy: 1, context)
                            if backend == "split" && (fullScreen || sidebar) {
                                // With the sidebar showing, left-column strips share one start. Without it only the top strip
                                // makes room for the full-screen sidebar button; the lower one keeps the full width.
                                let space = try XCTUnwrap(app.workspace.current)
                                let lower = try XCTUnwrap(space.panes.first { $0.id != space.layout.paneIDs.first })
                                let lowerRow = try XCTUnwrap(PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                                    .first { $0.configuration.item == .tab(lower.selected) })
                                let lowerStart = root.convert(lowerRow.bounds, from: lowerRow).minX
                                if sidebar {
                                    XCTAssertEqual(lowerStart, tabFrame.minX, accuracy: 0.5, "Left-column strips: \(context)")
                                } else {
                                    XCTAssertLessThan(lowerStart, tabFrame.minX - 1, "Lower strip keeps the full width: \(context)")
                                }
                                if size == 12.5 && !large {
                                    _ = try await PresentationTestSupport.capture(root, named: "split-\(fullScreen ? "fullscreen" : "windowed")-\(sidebar ? "sidebar" : "nosidebar")-window",
                                                                           in: "sidebar-header-validation")
                                }
                            }
                            if fullScreen {
                                // Strip tabs fill the bar, so the selected rule sits at its bottom for local and remote tabs alike.
                                XCTAssertEqual(tabFrame.height, glass ? AppTypography(contentSize: size).expanded(28) : height, accuracy: 0.5, "Tab height follows chrome: \(context)")
                            }
                            if fullScreen && sidebar {
                                // Upstream search opens above the footer, independently of the header row.
                                let field = try await PresentationTestSupport.openSpaceSearch(app.controller, in: root)
                                root.layoutSubtreeIfNeeded()
                                let fieldFrame = root.convert(field.bounds, from: field)
                                let fieldCenter = root.isFlipped ? fieldFrame.midY : root.bounds.height - fieldFrame.midY
                                XCTAssertGreaterThan(fieldCenter, tabCenter, "Sidebar search is below the tabs: \(context)")
                                XCTAssertTrue(root.bounds.contains(fieldFrame), "Sidebar search remains visible: \(context)")
                            } else if !fullScreen {
                                // Windowed, the tabs share the title row with the traffic lights.
                                let zoom = try XCTUnwrap(app.window.standardWindowButton(.zoomButton))
                                let zoomFrame = root.convert(zoom.convert(zoom.bounds, to: nil), from: nil)
                                let zoomCenter = root.isFlipped ? zoomFrame.midY : root.bounds.height - zoomFrame.midY
                                XCTAssertEqual(zoomCenter, tabCenter, accuracy: 1, "Traffic lights and tab: \(context)")
                            // Every windowed glass strip uses pills as tall as macOS's tab bar track, in or below the
                            // title row; flat strips fill their bar.
                            for tab in PresentationTestSupport.views(of: ReorderTrackingView.self, in: root) where glass {
                                switch tab.configuration.item {
                                case .tab, .window:
                                    XCTAssertEqual(root.convert(tab.bounds, from: tab).height, AppTypography(contentSize: size).expanded(28),
                                                   accuracy: 0.5, "Pill tab: \(context)")
                                default: break
                                }
                            }
                            }
                            let capture = try await PresentationTestSupport.capture(root)
                            let scale = CGFloat(capture.bitmap.pixelsWide) / root.bounds.width
                            let pixels = try XCTUnwrap(capture.bitmap.cgImage?.cropping(to:
                                CGRect(x: 0, y: top * scale, width: root.bounds.width * scale, height: height * scale)))
                            let snapshot = PresentationTestSupport.Snapshot(bitmap: NSBitmapImageRep(cgImage: pixels))
                            if fullScreen {
                                let reveal = try XCTUnwrap(PresentationTestSupport.views(of: FullScreenSidebarRevealView.self, in: root).first)
                                let button = root.convert(reveal.button.bounds, from: reveal.button)
                                let buttonTop = root.isFlipped ? button.midY : root.bounds.height - button.midY
                                XCTAssertEqual(buttonTop, top + height / 2, accuracy: 1)
                            if !sidebar && backend != "split" && !glass && !reveal.suppressed && !reveal.hosted {
                                // The strip's slot replaces its inset: one 12-point gap after the button, not both. The
                                // gap leads the strip (the selected tab may be a later one); a strip whose host mark
                                // stands in for the button has no button to measure from.
                                let leading = PresentationTestSupport.views(of: ReorderTrackingView.self, in: root)
                                    .map { root.convert($0.bounds, from: $0) }
                                    .filter { abs($0.midY - tabFrame.midY) < 1 }
                                    .map(\.minX).min() ?? tabFrame.minX
                                XCTAssertEqual(leading - button.maxX, 12, accuracy: 1, "Sidebar button gap: \(context)")
                            }
                            }
                            if PresentationTestSupport.saveOCRInputs {
                                try PresentationTestSupport.save(snapshot.bitmap,
                                    named: "\(glass ? "glass" : "classic")-\(backend)-\(size)-\(large ? "large" : "normal")-\(fullScreen ? "fullscreen" : "windowed")-\(sidebar ? "sidebar" : "nosidebar")",
                                    in: "sidebar-header-validation")
                            }
                        }
                    }
                }
            }
            app.controller.windowState.sidebarVisibilityOverride = nil
            try await setFullScreen(false)
            }
        }
    }

    func testSidebarThemeDefaultsAndPersistenceAreIndependentOfTerminalThemes() throws {
        let old = try JSONDecoder().decode(Preferences.self, from: Data("{\"theme\":\"Dracula\",\"lightTheme\":\"Solarized Light\"}".utf8))
        XCTAssertEqual(old.appTheme, .automatic)
        for theme in AppTheme.allCases {
            var preferences = old
            preferences.appTheme = theme
            let restored = try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences))
            XCTAssertEqual(restored, preferences)
            XCTAssertEqual(restored.theme, "Dracula")
            XCTAssertEqual(restored.lightTheme, "Solarized Light")
        }
        let data = Data(#"{"appTheme":"Removed Theme","sidebarTheme":"Removed Palette","appearance":"Removed Appearance","theme":"Dracula","lightTheme":"Solarized Light"}"#.utf8)
        let restored = try JSONDecoder().decode(Preferences.self, from: data)
        XCTAssertEqual(restored.appTheme, .automatic)
        XCTAssertEqual(restored.theme, "Dracula")
        XCTAssertEqual(restored.lightTheme, "Solarized Light")
        let saved = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(restored)) as? [String: Any])
        XCTAssertNil(saved["sidebarTheme"]); XCTAssertNil(saved["appearance"])
        XCTAssertEqual(saved["appTheme"] as? String, AppTheme.automatic.rawValue)
    }

    func testAutomaticThemeUpdatesOpenWindowsAndPreservesTerminalSurface() async throws {
        let app = try await TmuxWalkthrough()
        let originalAppearance = NSApp.appearance
        defer { await AppReplay.retire { NSApp.appearance = originalAppearance; await app.close() } }
        app.controller.settings.values.appTheme = .automatic
        app.controller.settings.values.theme = "Default"
        app.controller.settings.values.lightTheme = "Default"
        try app.runtime.apply(app.controller.settings.values)
        let id = try XCTUnwrap(app.workspace.activeSurfaceID)
        try await TestSupport.eventually { app.runtime.views[id]?.surface != nil }
        let surface = try XCTUnwrap(app.runtime.views[id]?.surface)
        for (appearance, palette): (NSAppearance.Name, SidebarTheme) in [(.aqua, .light), (.darkAqua, .dark), (.aqua, .light)] {
            NSApp.appearance = NSAppearance(named: appearance)
            app.runtime.systemAppearanceDidChange()
            try await TestSupport.eventually {
                SidebarThemeStore.shared.current == palette
                    && ChatThemeStore.shared.current.isDark == palette.isDark
                    && app.window.appearance?.name == appearance
            }
            XCTAssertTrue(app.runtime.views[id]?.surface === surface)
        }
        app.controller.settings.values.appTheme = .light
        try app.runtime.apply(app.controller.settings.values)
        NSApp.appearance = NSAppearance(named: .darkAqua)
        app.runtime.systemAppearanceDidChange()
        XCTAssertEqual(SidebarThemeStore.shared.current, .light)
        XCTAssertFalse(ChatThemeStore.shared.current.isDark)
        XCTAssertTrue(app.runtime.views[id]?.surface === surface)
    }

    func testAppThemePickerUpdatesDefaultTerminalAndChatColors() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let runtime = TerminalRuntime.shared
        let original = runtime.preferences, originalSidebar = SidebarThemeStore.shared.current
        runtime.start(preferences: original)
        defer { AppReplay.retire { runtime.stop(); SidebarThemeStore.shared.current = originalSidebar } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        var defaults = original
        defaults.theme = "Default"; defaults.lightTheme = "Default"; defaults.appTheme = .automatic
        try runtime.apply(defaults)
        try store.save(defaults)
        let workspace = Workspace()
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 740), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { AppReplay.retire { window.orderOut(nil); window.contentView = nil; window.close() } }
        let host = NSHostingView(rootView: SettingsView(store: store, workspace: workspace))
        window.contentView = host; window.makeKeyAndOrderFront(nil)
        try await PresentationTestSupport.selectSettingsTab("Theme", in: window)
        func shows(_ identifier: String) -> Bool { !PresentationTestSupport.accessibilityFrames(identifier, in: window).isEmpty }
        func click(_ identifier: String) async throws {
            try await TestSupport.eventually(diagnostic: "No \(identifier)") { shows(identifier) }
            let frame = try XCTUnwrap(PresentationTestSupport.accessibilityFrames(identifier, in: window).first)
            try PresentationTestSupport.click(window, at: NSPoint(x: frame.midX, y: frame.midY))
        }
        // Nautical is an easter egg: its switch shows only once its code unlocks it, which turns it on.
        let originalUnlock = SidebarThemeStore.shared.nauticalUnlocked
        defer { AppReplay.retire { SidebarThemeStore.shared.nauticalUnlocked = originalUnlock } }
        SidebarThemeStore.shared.nauticalUnlocked = false
        try await TestSupport.eventually { shows("settings-follow-system") }
        XCTAssertFalse(shows("settings-nautical"))
        let systemSide = SidebarThemeStore.systemIsDark ? "dark" : "light"
        // Each step's control and the theme it leaves: unlocking turns Nautical on; its switch off follows the system
        // again; Follow system off stays on the system's side, the switch's halves pick dark and light.
        let steps: [(control: String?, theme: AppTheme)] = [
            (nil, .nautical), ("settings-nautical", .automatic),
            ("settings-follow-system", SidebarThemeStore.systemIsDark ? .dark : .light),
            ("settings-scheme-in-use-\(systemSide == "dark" ? "light" : "dark")", SidebarThemeStore.systemIsDark ? .light : .dark),
            ("settings-follow-system", .automatic),
        ]
        for (step, (control, theme)) in steps.enumerated() {
            if let control { try await click(control) } else { SidebarThemeStore.shared.nauticalUnlocked = true }
            let palette = theme.sidebarTheme(systemIsDark: SidebarThemeStore.systemIsDark)
            try await TestSupport.eventually { store.values.appTheme == theme && SidebarThemeStore.shared.current == palette }
            XCTAssertEqual(runtime.preferences.theme, "Default")
            XCTAssertEqual(runtime.preferences.lightTheme, "Default")
            XCTAssertEqual(runtime.preferences.appTheme, theme)
            XCTAssertEqual(ChatThemeStore.shared.current.isDark, palette.isDark)
            if palette != .dark {
                for (actual, expected) in [(ChatThemeStore.shared.current.terminal, palette.palette.window),
                                           (ChatThemeStore.shared.current.accent, palette.palette.accent)] {
                    let rgb = try XCTUnwrap(NSColor(actual).usingColorSpace(.sRGB))
                    let target = try XCTUnwrap(NSColor(expected).usingColorSpace(.sRGB))
                    XCTAssertEqual(rgb.redComponent, target.redComponent, accuracy: 0.001)
                    XCTAssertEqual(rgb.greenComponent, target.greenComponent, accuracy: 0.001)
                    XCTAssertEqual(rgb.blueComponent, target.blueComponent, accuracy: 0.001)
                }
            }
            XCTAssertEqual(SettingsStore(file: directory.appendingPathComponent("settings.json")).values.appTheme, theme)
            _ = try await PresentationTestSupport.capture(window, named: "settings-sidebar-\(step)-\(theme.rawValue)")
        }
    }

    func testExplicitColorSchemesRemainIndependentOfAppTheme() throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        let runtime = TerminalRuntime.shared
        let original = runtime.preferences
        runtime.start(preferences: original)
        defer { AppReplay.retire { runtime.stop(); SidebarThemeStore.shared.current = original.resolvedSidebarTheme } }
        var preferences = original
        preferences.theme = "dispatch-black"; preferences.lightTheme = "dispatch-black"
        try runtime.apply(preferences)
        let chat = ChatThemeStore.shared.current
        for theme in SidebarTheme.allCases where AppTheme(rawValue: theme.rawValue) != nil {
            preferences.appTheme = AppTheme(rawValue: theme.rawValue)!
            try runtime.apply(preferences)
            // The scheme keeps the colors; Nautical's radio log is the app theme's layout, not a color.
            var expected = chat
            expected.radioLog = theme == .nautical
            XCTAssertEqual(ChatThemeStore.shared.current, expected)
            XCTAssertFalse(preferences.usesDefaultColorScheme(systemIsDark: true))
            XCTAssertFalse(preferences.usesDefaultColorScheme(systemIsDark: false))
        }
        preferences.theme = "Default"
        preferences.appTheme = .automatic
        XCTAssertTrue(preferences.usesDefaultColorScheme(systemIsDark: true))
        XCTAssertFalse(preferences.usesDefaultColorScheme(systemIsDark: false))
        preferences.appTheme = .dark
        XCTAssertTrue(preferences.usesDefaultColorScheme(systemIsDark: false))
        preferences.appTheme = .light
        XCTAssertFalse(preferences.usesDefaultColorScheme(systemIsDark: true))
    }

    func testThemeSelectorsFollowAppearance() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let runtime = TerminalRuntime.shared
        let original = runtime.preferences, originalSidebar = SidebarThemeStore.shared.current
        runtime.start(preferences: original)
        defer { AppReplay.retire {
            try? runtime.apply(original)
            runtime.stop()
            SidebarThemeStore.shared.current = originalSidebar
        } }
        let directory = System.temporary.appendingPathComponent(System.uuid().uuidString)
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let store = SettingsStore(file: directory.appendingPathComponent("settings.json"))
        // Tall enough to show Style's Theme row.
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 760),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let content = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace()))
        window.contentView = content
        window.makeKeyAndOrderFront(nil)
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        // The color schemes are on Theme's own page, unfolded.
        try await PresentationTestSupport.selectSettingsTab("Theme", in: window)
        try await Task.sleep(for: .milliseconds(250))
        _ = try await PresentationTestSupport.capture(window, named: "settings-custom-color-schemes")
        // The page may run past the window: scroll through it, reading each view.
        let scroll = try XCTUnwrap(PresentationTestSupport.views(of: NSScrollView.self, in: content).first { !$0.isHiddenOrHasHiddenAncestor })
        let document = try XCTUnwrap(scroll.documentView)
        let bottom = max(0, document.bounds.height - scroll.contentView.bounds.height)
        var expanded = "", offset: CGFloat = 0
        while true {
            expanded += "\n" + (try await PresentationTestSupport.capture(window).text())
            if expanded.contains("Appearance") || offset >= bottom { break }
            offset = min(bottom, offset + scroll.contentView.bounds.height * 0.6)
            scroll.contentView.scroll(to: NSPoint(x: 0, y: offset))
            scroll.reflectScrolledClipView(scroll.contentView)
        }
        XCTAssertTrue(expanded.contains("Appearance"), expanded)
        // Each side's first bundled scheme, as the gallery lists it.
        let listed = ColorSchemes(directory: System.resources.appendingPathComponent("ghostty/themes")).filtered(for: .typical)
        func firstScheme(light: Bool) -> String? {
            let side = light ? listed.light : listed.dark
            return (light ? SchemeGroup.light : SchemeGroup.dark).lazy.compactMap { group in side.first { listed.groups[$0] == group } }.first
        }
        // The switch's halves are labelled Dark and Light, their values the schemes; Nautical's line is the name alone.
        func inUse(_ side: String) -> [String] {
            PresentationTestSupport.accessibilityLabels("settings-scheme-in-use-\(side)", in: window).filter { $0 != "Dark" && $0 != "Light" }
        }
        func label(_ value: String) -> String { value == "Default" ? "Dispatch" : value }
        /// Scrolls down the page until the element shows; its frame.
        func find(_ identifier: String) async throws -> NSRect {
            let end = { max(0, document.bounds.height - scroll.contentView.bounds.height) }
            scroll.contentView.scroll(to: .zero)
            scroll.reflectScrolledClipView(scroll.contentView)
            // Accessibility frames trail a jump across the page.
            try await Task.sleep(for: .milliseconds(300))
            var found: NSRect?
            // A tile counts once it is wholly below the bar pinned over the scrolling tiles, where a click reaches it.
            let tile = identifier.hasPrefix("settings-scheme-") && !identifier.hasPrefix("settings-scheme-in-use-")
            try await TestSupport.eventually(timeout: .seconds(15), diagnostic: "No \(identifier)") {
                found = PresentationTestSupport.accessibilityFrames(identifier, in: window).first
                if tile, let frame = found,
                   let bar = PresentationTestSupport.accessibilityFrames("settings-surprise-scheme-dark", in: window).first
                    ?? PresentationTestSupport.accessibilityFrames("settings-surprise-scheme-light", in: window).first,
                   frame.maxY > bar.minY - 10 || frame.minY < 0 { found = nil }
                if found == nil {
                    let step = scroll.contentView.bounds.height * 0.5
                    let next = min(end(), scroll.contentView.bounds.minY + step)
                    scroll.contentView.scroll(to: NSPoint(x: 0, y: next))
                    scroll.reflectScrolledClipView(scroll.contentView)
                }
                return found != nil
            }
            return try XCTUnwrap(found)
        }
        /// What the page's last two screens read: Fun, last in the gallery, and Your color schemes. The lazy grid's tiles
        /// that far down don't reliably reach accessibility, so the text is read.
        func bottomText() async throws -> String {
            var text = ""
            for lift: CGFloat in [0, 400] {
                scroll.contentView.scroll(to: NSPoint(x: 0, y: max(0, document.bounds.height - scroll.contentView.bounds.height - lift)))
                scroll.reflectScrolledClipView(scroll.contentView)
                try await Task.sleep(for: .milliseconds(300))
                text += "\n" + (try await PresentationTestSupport.capture(window).text())
            }
            return text
        }
        let systemSide = SidebarThemeStore.systemIsDark ? "dark" : "light"
        for appearance: AppTheme in [.automatic, .light, .dark, .nautical, .automatic] {
            var values = store.values
            values.appTheme = appearance
            let darkAppearance = appearance.isDark(systemIsDark: SidebarThemeStore.systemIsDark)
            try store.save(values)
            // The switch names both sides' schemes; Nautical, dark only, names its own.
            try await TestSupport.eventually(diagnostic: "dark=\(inUse("dark")) light=\(inUse("light"))") {
                appearance == .nautical ? inUse("dark") == [label(values.theme)] && inUse("light").isEmpty
                    : inUse("dark") == [label(values.theme)] && inUse("light") == [label(values.lightTheme)]
            }
            XCTAssertEqual(store.values.lightTheme, values.lightTheme)
            XCTAssertEqual(store.values.theme, values.theme)
            if appearance == .automatic {
                // Following the system, the gallery opens on its side and Fun holds both sides' schemes once: the
                // other side's fun ones are chosen for this side too.
                let otherFun = systemSide == "dark" ? "Cotton Candy" : "Root Access"
                // The switch and Surprise me stay pinned at the top while the tiles scroll. OCR can come back empty
                // for a frame still settling: read again.
                var bottom = ""
                try await TestSupport.eventually(timeout: .seconds(10), diagnostic: bottom) {
                    bottom = try await bottomText()
                    return bottom.contains(otherFun) && bottom.contains("Surprise me")
                }
                // The other half only switches the side being chosen for: the app keeps following.
                let other = systemSide == "dark" ? "light" : "dark"
                let half = try await find("settings-scheme-in-use-\(other)")
                try PresentationTestSupport.click(window, at: NSPoint(x: half.midX, y: half.midY))
                _ = try await find("settings-scheme-\(other)-Default")
                let otherSideFun = otherFun == "Cotton Candy" ? "Root Access" : "Cotton Candy"
                var otherBottom = ""
                try await TestSupport.eventually(timeout: .seconds(10), diagnostic: otherBottom) {
                    otherBottom = try await bottomText()
                    return otherBottom.contains(otherSideFun)
                }
                XCTAssertEqual(store.values.appTheme, .automatic)
                // That side isn't in use yet, which the bar says, offering it now.
                _ = try await find("settings-scheme-use-now")
                // Follow system off keeps the side showing, not the system's.
                let follow = try await find("settings-follow-system")
                try PresentationTestSupport.click(window, at: NSPoint(x: follow.midX, y: follow.midY))
                try await TestSupport.eventually { store.values.appTheme == (other == "light" ? .light : .dark) }
                XCTAssertTrue(PresentationTestSupport.accessibilityFrames("settings-scheme-use-now", in: window).isEmpty)
            } else {
                // A click on another scheme's tile chooses it for the side showing.
                let side = darkAppearance ? "dark" : "light"
                let current = darkAppearance ? values.theme : values.lightTheme
                let first = try XCTUnwrap(firstScheme(light: !darkAppearance))
                let choice = current == first ? "Default" : first
                let frame = try await find("settings-scheme-\(side)-\(choice)")
                try PresentationTestSupport.click(window, at: NSPoint(x: frame.midX, y: frame.midY))
                try await TestSupport.eventually {
                    store.values.theme == (darkAppearance ? choice : values.theme)
                        && store.values.lightTheme == (darkAppearance ? values.lightTheme : choice)
                }
                _ = try await PresentationTestSupport.capture(window, named: "settings-color-scheme-\(appearance.rawValue)")
                if appearance == .light {
                    // Not following, the switch is the appearance: its Dark half makes the app dark.
                    let half = try await find("settings-scheme-in-use-dark")
                    try PresentationTestSupport.click(window, at: NSPoint(x: half.midX, y: half.midY))
                    try await TestSupport.eventually { store.values.appTheme == .dark }
                }
            }
        }
    }

    func testFontShortcutsSaveAndApplyConfiguredSize() throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent("dispatch-font-shortcuts-\(System.uuid())")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        var expected = Preferences()
        expected.spaceOrder = .tree
        try store.save(expected)
        let controller = AppDelegate(settings: store)
        let previousMenu = NSApp.mainMenu
        let runtime = TerminalRuntime.shared
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: false)
        runtime.start(preferences: expected)
        defer { AppReplay.retire {
            NSApp.mainMenu = previousMenu
            runtime.stop()
            runtime.chat = previousChat
        } }
        XCTAssertNil(runtime.error)
        controller.buildMenus()

        func shortcut(_ characters: String, keyCode: UInt16, modifiers: NSEvent.ModifierFlags = .command,
                      size: Double) throws {
            let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: modifiers,
                timestamp: 0, windowNumber: 0, context: nil, characters: characters,
                charactersIgnoringModifiers: characters, isARepeat: false, keyCode: keyCode))
            XCTAssertTrue(NSApp.mainMenu?.performKeyEquivalent(with: event) == true)
            expected.fontSize = size
            XCTAssertEqual(store.values, expected)
            XCTAssertEqual(runtime.preferences, expected)
            XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: Data(contentsOf: file)), expected)
        }
        // 1 pt steps from the default.
        let base = Preferences().fontSize
        try shortcut("+", keyCode: 24, modifiers: [.command, .shift], size: base + 1)
        try shortcut("=", keyCode: 24, size: base + 2)
        try shortcut("+", keyCode: 69, size: base + 3)
        try shortcut("-", keyCode: 27, size: base + 2)
        try shortcut("0", keyCode: 29, size: base)
        for (start, key, code, limit) in [(31.5, "+", UInt16(69), 32.0), (8.5, "-", UInt16(27), 8.0)] {
            expected.fontSize = start
            try runtime.apply(expected)
            try store.save(expected)
            try shortcut(key, keyCode: code, size: limit)
            try shortcut(key, keyCode: code, size: limit)
        }
    }

    func testRetainedSettingsReflectExternalChangesAndPreserveThemWhenEditing() async throws {
        let restoreRuntime = TestSupport.preserveRuntime()
        defer { AppReplay.retire { restoreRuntime() } }
        try DesktopTestSupport.requireUnlocked()
        let directory = System.temporary.appendingPathComponent("dispatch-settings-\(System.uuid())")
        defer { AppReplay.retire { try? FileManager.default.removeItem(at: directory) } }
        let file = directory.appendingPathComponent("settings.json")
        let store = SettingsStore(file: file)
        var initial = Preferences()
        initial.fontSize = 14.5
        try store.save(initial)

        let runtime = TerminalRuntime.shared
        let previousChat = runtime.chat
        runtime.chat = ChatCoordinator(enabled: false)
        runtime.start(preferences: initial)
        defer { AppReplay.retire { runtime.stop(); runtime.chat = previousChat } }
        XCTAssertNil(runtime.error)
        XCTAssertNotNil(runtime.engine)

        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 550),
                              styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let content = NSHostingView(rootView: SettingsView(store: store, workspace: Workspace()))
        window.contentView = content
        defer { AppReplay.retire { window.close(); window.contentView = nil } }
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        try await PresentationTestSupport.selectSettingsTab("General", in: window)
        func fontSizeIsVisible(_ value: Double) async throws -> Bool {
            let text = try await PresentationTestSupport.capture(content).text()
            return text.contains(String(format: "%.1f", value))
        }
        try await TestSupport.eventually(interval: .milliseconds(100), diagnostic: "The settings font size did not appear") {
            try await fontSizeIsVisible(initial.fontSize)
        }

        // AppDelegate retains this same hosting view when Settings closes.
        // Sidebar order changes and other external saves must refresh its draft.
        window.close()
        var external = store.values
        external.spaceOrder = .tree
        external.fontSize = 18.5
        try store.save(external)
        window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(window.contentView === content)
        try await TestSupport.eventually(interval: .milliseconds(100), diagnostic: "Reopened settings still show the stale font size") {
            try await fontSizeIsVisible(external.fontSize)
        }

        _ = try await PresentationTestSupport.capture(content, named: "settings-sync", in: "ui-audit")
        let slider = try XCTUnwrap(PresentationTestSupport.views(of: NSSlider.self, in: content).first)
        XCTAssertEqual(slider.minValue, 8)
        XCTAssertEqual(slider.maxValue, 22)
        XCTAssertEqual(slider.doubleValue, external.fontSize)
        let dropdowns = PresentationTestSupport.views(of: NSPopUpButton.self, in: content)
        // Settings' controls keep their own typography, not the content size being edited.
        let controlSize = AppFont.native(size: SettingsView.typography.size(.label)).pointSize
        XCTAssertFalse(dropdowns.isEmpty)
        XCTAssertTrue(dropdowns.allSatisfy { $0.font?.pointSize == controlSize }, dropdowns.map { "\($0.font?.pointSize ?? 0)" }.description)
        XCTAssertTrue(window.makeFirstResponder(slider))
        var expected = external
        expected.fontSize += 0.5
        let right = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: "\u{f703}", charactersIgnoringModifiers: "\u{f703}",
            isARepeat: false, keyCode: 124))
        slider.keyDown(with: right)
        try await TestSupport.eventually(diagnostic: "The native font change was not saved") {
            store.values.fontSize == expected.fontSize
        }
        XCTAssertEqual(store.values, expected, "Editing font size must preserve the external sidebar order")
        XCTAssertEqual(runtime.preferences, expected)
        try await TestSupport.eventually {
            dropdowns.allSatisfy { $0.font?.pointSize == controlSize }
        }
        let saved = try JSONDecoder().decode(Preferences.self, from: Data(contentsOf: file))
        XCTAssertEqual(saved, expected, "The complete settings file must preserve externally updated fields")
    }
}

private struct RemoteTabHighlightPreview: View {
    let highlight: RemoteTabHighlight
    let tint: HostTint?
    var strip = true

    var body: some View {
        VStack(spacing: 0) {
            if strip { Color.clear.frame(height: 30).hostTintStrip(tint) }
            Color.clear
        }
        .frame(width: 240, height: 160)
        .background(Chrome.window)
        .hostTintBorder(tint, surfaceID: nil, stripHeight: strip ? 30 : 0)
        .environment(\.remoteTabHighlight, highlight)
        .id(tint)
    }
}

extension SettingsSynchronizationTests {
    /// Settings › Font's interface font: San Francisco (SF Rounded, as chat's) at Source Code Pro's lowercase height by
    /// default, the terminal font (Same as code) on request. The key was renamed with the default, so a choice saved
    /// under the old key is dropped; Source Code Pro, the choice before Same as code, is kept as Same as code.
    func testInterfaceFontDefaultsToSystemAndSwitchesToSameAsCode() throws {
        let decode = { (json: String) in try JSONDecoder().decode(Preferences.self, from: Data(json.utf8)).interfaceFont }
        XCTAssertEqual(try decode("{}"), .system)
        XCTAssertEqual(try decode(#"{"interfaceTypeface":"Unknown"}"#), .system)
        XCTAssertEqual(try decode(#"{"interfaceFont":"Source Code Pro"}"#), .system)
        XCTAssertEqual(try decode(#"{"interfaceTypeface":"Source Code Pro"}"#), .sameAsCode)
        var preferences = Preferences(); preferences.interfaceFont = .sameAsCode
        XCTAssertEqual(try JSONDecoder().decode(Preferences.self, from: JSONEncoder().encode(preferences)).interfaceFont, .sameAsCode)

        let store = InterfaceFontStore.shared, previous = store.current, family = store.codeFamily
        defer { store.current = previous; store.codeFamily = family }
        store.current = .sameAsCode
        store.codeFamily = "Source Code Pro"
        XCTAssertEqual(AppFont.native(size: 14).fontName, "SourceCodePro-Regular")
        XCTAssertEqual(AppFont.native(size: 14, semibold: true).fontName, "SourceCodePro-SemiBold")
        XCTAssertEqual(AppFont.native(size: 14).pointSize, 14)
        // The terminal font's own faces: Bold where it has no SemiBold, Latin Modern Mono's bold from Light's family.
        store.codeFamily = "Fira Code"
        XCTAssertEqual(AppFont.native(size: 14).fontName, "FiraCode-Regular")
        XCTAssertEqual(AppFont.native(size: 14, semibold: true).fontName, "FiraCode-Bold")
        XCTAssertNotEqual(AppFont.ui(size: 14), Font.custom("SourceCodePro-Regular", size: 14))
        store.codeFamily = "Latin Modern Mono"
        XCTAssertEqual(AppFont.native(size: 14).fontName, "LMMono10-Regular")
        XCTAssertEqual(AppFont.native(size: 14, semibold: true).fontName, "LMMonoLt10-Bold")
        store.codeFamily = "Inconsolata"
        XCTAssertEqual(Double(AppFont.native(size: 14).pointSize), 14 * TerminalFontScale.factor("Inconsolata"), accuracy: 0.001,
                       "at the terminal's size")
        // A terminal font since removed from this Mac draws Source Code Pro.
        store.codeFamily = "Uninstalled Mono"
        XCTAssertEqual(AppFont.native(size: 14).fontName, "SourceCodePro-Regular")
        // Code text (paths, commands, color values) is the terminal font whichever the interface font.
        store.current = .system
        store.codeFamily = "Fira Code"
        XCTAssertEqual(AppFont.code(size: 14), .custom("FiraCode-Regular", size: 14 * TerminalFontScale.factor("Fira Code")).weight(.regular))
        store.codeFamily = "Source Code Pro"
        XCTAssertEqual(AppFont.code(size: 14), .custom("SourceCodePro-Regular", size: 14).weight(.regular))
        store.current = .system
        let system = AppFont.native(size: 14), code = try XCTUnwrap(NSFont(name: "SourceCodePro-Regular", size: 14))
        XCTAssertEqual(system.familyName, ChatFont.system.systemFont(ofSize: 14)?.familyName, "SF Rounded")
        XCTAssertEqual(AppFont.native(size: 14, semibold: true).familyName, system.familyName)
        let digits = ["1111", "0000"].map { ($0 as NSString).size(withAttributes: [.font: system]).width }
        XCTAssertEqual(digits[0], digits[1], "monospaced digits")
        XCTAssertEqual(try XCTUnwrap(TerminalFontScale.lowercaseHeight(system as CTFont)),
                       try XCTUnwrap(TerminalFontScale.lowercaseHeight(code as CTFont)), accuracy: 0.05, "the same lowercase height")
        XCTAssertNotEqual(AppFont.ui(size: 14), Font.custom("SourceCodePro-Regular", size: 14))
        // A selected title turns semibold at its regular width, so it neither shifts nor truncates sooner.
        for title in ["billing", "api-refactor", "claude · fix the flaky retry test"] {
            let tracking = AppFont.semiboldTracking(title, size: 13.5)
            XCTAssertLessThan(tracking, 0, title)
            // Tracking adds to the font's pair kerning; an explicit kern of 0 would turn that kerning off instead.
            let width = { (font: NSFont, tracking: CGFloat?) in
                NSAttributedString(string: title, attributes: [.font: font].merging(tracking.map { [.tracking: $0] } ?? [:]) { $1 })
                    .size().width
            }
            XCTAssertEqual(width(AppFont.native(size: 13.5, semibold: true), tracking), width(AppFont.native(size: 13.5), nil),
                           accuracy: 0.5, title)
        }
    }
}
