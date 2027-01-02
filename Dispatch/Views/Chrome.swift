import SwiftUI
import Observation

/// Resolved app palettes. Automatic appearance selects dark or light.
enum SidebarTheme: String, Codable, CaseIterable, Sendable {
    case dark, light, nautical
    var label: String { rawValue.capitalized }
    /// Dark palettes: dark system appearance, the dark terminal scheme and light-on-dark host tones.
    var isDark: Bool { self == .dark || self == .nautical }
    var palette: SidebarPalette { SidebarPalette(theme: self) }

    #if canImport(AppKit)
    /// Default terminal colors use the app palette. Explicit Ghostty schemes bypass these overrides.
    @MainActor var defaultColorSchemeOverrides: String {
        guard self != .dark else { return "" } // Preserve dispatch-black.
        func hex(_ color: Color) -> String {
            let rgb = NSColor(color).usingColorSpace(.sRGB)!
            return String(format: "#%02x%02x%02x", Int((rgb.redComponent * 255).rounded()),
                          Int((rgb.greenComponent * 255).rounded()), Int((rgb.blueComponent * 255).rounded()))
        }
        // Light palettes take ANSI colors dark enough to read on them; dark palettes take the dispatch scheme's.
        // Nautical's deck matches its radio: a phosphor scheme, every hue pulled toward the radar's green-black.
        let colors = self == .nautical
            ? [hex(palette.control), "#e0846e", "#7fd3a1", "#d9c46a", "#6fb3c9", hex(palette.accent), "#7fd3b4", hex(palette.secondary),
               hex(palette.detail), "#f0a08c", "#a3e3bd", "#ebd98f", "#9ccce0", hex(palette.accent), "#a7e6cc", hex(palette.ink)]
            : isDark
            ? [hex(palette.control), "#e07b7b", "#7fd3a1", "#d9b36a", "#7ea6c9", hex(palette.accent), "#6fb3aa", hex(palette.secondary),
               hex(palette.detail), "#ec9b9b", "#a3e3bd", "#e8cb8f", "#a3c4df", hex(palette.accent), "#9ad0c9", hex(palette.ink)]
            : [hex(palette.ink), "#b33d46", "#2f7d48", "#946515", "#356a9a", hex(palette.accent), "#247b78", hex(palette.secondary),
               hex(palette.muted), "#bd3545", "#267342", "#88600e", "#285f98", hex(palette.accent), "#206f70", hex(palette.ink)]
        return """
        background = \(hex(palette.window))
        foreground = \(hex(palette.ink))
        cursor-color = \(hex(palette.ink))
        cursor-text = \(hex(palette.window))
        selection-background = \(hex(palette.hostGroup))
        selection-foreground = \(hex(palette.ink))
        \(colors.enumerated().map { "palette = \($0.offset)=\($0.element)" }.joined(separator: "\n"))
        """
    }
    #endif
}

struct SidebarPalette: Hashable, Sendable {
    let theme: SidebarTheme
    /// The system's Increase Contrast (Accessibility › Display): the secondary inks get stronger.
    var increasedContrast = false
    /// A terminal scheme's colours for what stands on its background (`Chrome.content`); nil: the app's own.
    var scheme: Scheme?
    var isDark: Bool { theme.isDark }

    /// The colours text and lines on a scheme's background take from it, as Chat's do. What means something keeps the app's
    /// (`green`, `warning`): a scheme's may be alike or swapped.
    struct Scheme: Hashable, Sendable {
        var background, ink, secondary, muted, faint, accent, line, control, raised, branch: Color
    }
    /// Nautical, the hidden theme Settings unlocks, is a harbour's vessel traffic radar: green-black chrome, phosphor
    /// green accent and gray-green ink.
    private func color(_ dark: UInt32, _ light: UInt32, _ nautical: UInt32) -> Color {
        let hex: UInt32
        switch theme {
        case .dark: hex = dark; case .light: hex = light; case .nautical: hex = nautical
        }
        return Color(red: Double((hex >> 16) & 255) / 255, green: Double((hex >> 8) & 255) / 255, blue: Double(hex & 255) / 255)
    }
    var window: Color { scheme?.background ?? color(0x131315, 0xf6f6f8, 0x0c100d) }
    /// What the terminal and chat sit on: Dark keeps dispatch-black's near-black; other palettes use the window.
    var terminal: Color { theme == .dark ? Chrome.terminal : window }
    var sidebar: Color { scheme?.control ?? color(0x16161a, 0xececef, 0x0e130f) }
    var border: Color { scheme?.line ?? (theme == .dark ? .white.opacity(0.08) : color(0, 0xdcdce0, 0x1f2a21)) }
    var sidebarDivider: Color { scheme?.line ?? color(0x212121, 0xcdcdd1, 0x1f2a21) }
    var ink: Color { scheme?.ink ?? color(0xececf0, 0x131318, 0xdfe8df) }
    var secondary: Color { scheme?.secondary ?? color(0xc9c9ce, 0x2e2e36, 0x9aa89b) }
    var muted: Color { if let scheme { return increasedContrast ? scheme.secondary : scheme.muted }; return increasedContrast ? strongDetail : color(0x8f8f98, 0x767680, 0x7c8c7e) }
    /// Decoration and the terminal's bright black; text uses `detailText`.
    var detail: Color { if scheme != nil { return muted }; return increasedContrast ? detailText : color(0x5c5c64, 0x8a8a94, 0x55635a) }
    /// Secondary text on the sidebar (branches, the search field's prompt and ⌘P, counts): at least 4.5:1 against
    /// `sidebar` (7:1 with Increase Contrast), as WCAG asks of text.
    var detailText: Color { if scheme != nil { return muted }; return increasedContrast ? strongDetail : color(0x84848d, 0x666670, 0x748476) }
    private var strongDetail: Color { color(0xa3a3ab, 0x4a4a52, 0x9aa89b) }
    /// Decoration only (rules, a disabled control's glyph), never text.
    var faint: Color { if let scheme { return increasedContrast ? scheme.muted : scheme.faint }; return increasedContrast ? color(0x84848d, 0x666670, 0x748476) : color(0x3f3f47, 0xb0b0b8, 0x2c3b2e) }
    var accent: Color { scheme?.accent ?? color(0xe07be0, 0xb8449e, 0x8be28f) }
    var green: Color { color(0x7fd3a1, 0x2f9a5c, 0x7fd3a1) }
    var warning: Color { color(0xd9b36a, 0xb07a1a, 0xd9b36a) }
    /// The commit graph's lanes: the current branch a vivid green, merged branches slate (Nautical's grey-green).
    var graphCurrent: Color { scheme?.branch ?? color(0x3fd98a, 0x12804a, 0x3fd98a) }
    var graphMerged: Color { scheme?.muted ?? color(0x8fa6c7, 0x56698a, 0x9aa89b) }
    var selection: Color { (isDark ? Color.white : Color.black).opacity(0.07) }
    var hover: Color { (isDark ? Color.white : Color.black).opacity(0.04) }
    var hostGroup: Color { theme == .dark ? Chrome.terminal.opacity(0.55) : color(0, 0xe4e4e8, 0x111612) }
    var field: Color { scheme?.control ?? color(0x111114, 0xf6f6f8, 0x111612) }
    var control: Color { scheme?.control ?? color(0x1d1d21, 0xe9e9ed, 0x1f2a21) }
    var controlBorder: Color { scheme?.line ?? color(0x2a2a30, 0xd0d0d6, 0x2c3b2e) }
    var sidebarDetail: Color { scheme?.muted ?? color(0x6f6f78, 0x767680, 0x7c8c7e) }
    var sidebarHostLabel: Color { scheme?.muted ?? color(0x9a9aa2, 0x767680, 0x9aa89b) }
    var sidebarAction: Color { scheme?.control ?? color(0x232328, 0xe9e9ed, 0x1f2a21) }
    var selectedControl: Color { scheme?.raised ?? color(0x2e2e34, 0xffffff, 0x2c3b2e) }
    var separator: Color { scheme?.line ?? color(0x1c1c20, 0xe3e3e7, 0x141b16) }
}

@MainActor @Observable
final class SidebarThemeStore {
    static let shared = SidebarThemeStore()
    #if canImport(AppKit)
    static var systemIsDark: Bool {
        NSApp.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
    }
    #endif
    var current = SidebarTheme.dark
    /// Typing `AppTheme.nauticalCode` in Settings sets this for the rest of the run.
    var nauticalUnlocked = false
    /// The system's Increase Contrast, followed while the app runs (`Chrome.palette` reads it).
    var increasedContrast = false

    init() {
        #if canImport(AppKit)
        increasedContrast = NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast
        NSWorkspace.shared.notificationCenter.addObserver(forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification,
                                                          object: nil, queue: .main) { _ in
            MainActor.assumeIsolated {
                SidebarThemeStore.shared.increasedContrast = NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast
            }
        }
        #endif
    }
}

@MainActor
enum Chrome {
    static let paneContentInset: CGFloat = 22
    /// Tab strips' side inset: chrome lines up across panes and sits near terminal text, while chat keeps
    /// `paneContentInset` for reading.
    static let stripInset: CGFloat = 12
    /// The full-screen sidebar button's inset from the screen's leading edge.
    static let sidebarButtonInset: CGFloat = 8
    #if canImport(AppKit)
    /// The full-screen sidebar button (a circle the host mark's size, StripHostMark.size) plus a 12-point gap. It
    /// replaces the strip's leading inset. Liquid Glass keeps 52 points.
    static func sidebarSlotWidth(_ typography: AppTypography) -> CGFloat {
        LiquidGlassStore.shared.active ? 52 : sidebarButtonInset + StripHostMark.size(typography).width + 12
    }

    /// The row leading a full-screen window that has no tab strip (one tab): the edge reveal's host mark and the
    /// floating mode switch center on it, where a strip's would sit.
    static func bareLeadingRowHeight(_ typography: AppTypography) -> CGFloat {
        typography.expanded(LiquidGlassStore.shared.active ? 38 : 30)
    }
    #endif
    static var palette: SidebarPalette {
        SidebarPalette(theme: SidebarThemeStore.shared.current, increasedContrast: SidebarThemeStore.shared.increasedContrast)
    }
    /// The app's palette as it reads on a dark ground, or a light one.
    static func palette(onDark dark: Bool) -> SidebarPalette {
        let own = palette
        return own.isDark == dark ? own : SidebarPalette(theme: dark ? .dark : .light, increasedContrast: own.increasedContrast)
    }
    static var window: Color { palette.window }
    static var sidebar: Color { palette.sidebar }
    nonisolated static let terminal = Color(red: 13/255, green: 13/255, blue: 15/255)
    static var border: Color { palette.border }
    static var ink: Color { palette.ink }
    static var muted: Color { palette.muted }
    /// Sidebar keybind hints and host status labels share this dimmer tone.
    static var sidebarHint: Color { palette.muted.opacity(0.7) }
    static var accent: Color { palette.accent }
    static var colorScheme: ColorScheme { palette.isDark ? .dark : .light }
}

extension EnvironmentValues {
    /// The palette for the ground a view stands on, where that is not the app's own: the compact sidebar's, in a scheme
    /// darker or lighter than the app.
    @Entry var groundPalette: SidebarPalette? = nil
}

extension View {
    func chromePanel(_ fill: Color = Chrome.sidebar, cornerRadius: CGFloat = 8) -> some View {
        background(fill, in: RoundedRectangle(cornerRadius: cornerRadius))
            .overlay(RoundedRectangle(cornerRadius: cornerRadius).strokeBorder(Chrome.border))
    }
}
