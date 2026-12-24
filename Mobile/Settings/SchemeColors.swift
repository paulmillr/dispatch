import DispatchCore
import SwiftUI
import UIKit

/// The app's named colours (`MobileColors`) in a terminal scheme's: the canvas its background, cards and fills a step
/// from it toward the text, code in its palette. The app's tint is its blue, as the Mac's links and controls are; its
/// magenta marks chat's own (bubbles, Send, Allow, the working spark, the caret), as the Mac's chat (`ChatTheme`). What says a state
/// (added, removed, failed, amber) keeps its hue and only moves toward the text where the scheme's background would
/// hide it. Text outside code and chat stays the system's labels, translucent over the scheme's canvas: a foreground style
/// set around a screen would also repaint what the system tints or greys in it (buttons, list headers, values).
/// Dispatch's own three (`TerminalSchemes.own`) have none: they keep the asset catalog's colours exactly.
///
/// It travels as a trait (`SchemeColorsTrait`), so a view draws `Color.canvas` and never asks which scheme is on.
final class SchemeColors: Equatable, Sendable {
    /// The scheme's file; two of one file are equal.
    let file: String
    /// The side it is drawn on, by its background (`AppSchemes`).
    let dark: Bool
    private let colors: [Role: UIColor]

    static func == (a: SchemeColors, b: SchemeColors) -> Bool { a.file == b.file }

    subscript(role: Role) -> UIColor? { colors[role] }

    /// The colours a scheme gives, by their name in the asset catalog.
    enum Role: String, CaseIterable, Sendable {
        case canvas = "Canvas", groupedRow = "GroupedRow", raisedRow = "RaisedRow", approvalCode = "ApprovalCode"
        case accent = "AccentColor", onAccent = "OnAccent"
        case chatAccent = "ChatAccent", onChatAccent = "OnChatAccent"
        case bubbleUser = "BubbleUser", bubbleUserText = "BubbleUserText", bubbleAgent = "BubbleAgent"
        case hairline = "Hairline", thinkingBorder = "ThinkingBorder", chipBorder = "ChipBorder"
        case chipFill = "ChipFill", faintFill = "FaintFill", lens = "Lens"
        case shimmerBase = "ShimmerBase", shimmerHighlight = "ShimmerHighlight"
        case codeInk = "CodeInk", codeKeyword = "CodeKeyword", codeCall = "CodeCall", codeString = "CodeString"
        case codeType = "CodeType", codeNumber = "CodeNumber", codeComment = "CodeComment"
        case codePanel = "CodePanel", codePanelBorder = "CodePanelBorder", codePanelRule = "CodePanelRule", codeChip = "CodeChip"
        /// Kept, and made legible.
        case added = "Added", destructive = "Destructive", caution = "Caution", limitCaution = "LimitCaution"
        case stepRead = "StepRead", stepThink = "StepThink", stepRun = "StepRun", stepTool = "StepTool"
        case graphCurrent = "GraphCurrent", graphMerged = "GraphMerged"

        /// The catalog's name behind it: a few roles share one there, and only a scheme tells them apart.
        var catalogName: String {
            switch self {
            case .chatAccent: Role.accent.rawValue
            case .onChatAccent: Role.onAccent.rawValue
            case .codeCall: Role.stepRead.rawValue
            default: rawValue
            }
        }

        static let kept: [Role: Double] = [
            .added: 4.5, .destructive: 4.5, .caution: 4.5, .limitCaution: 4.5,
            .stepRead: 4.5, .stepThink: 4.5, .stepRun: 4.5, .stepTool: 4.5, .graphCurrent: 3, .graphMerged: 3,
        ]
    }

    /// `file`'s colours (a stored choice); nil for Dispatch's own, and for one the app does not have.
    @MainActor static func current(file: String?) -> SchemeColors? {
        guard let file = TerminalSchemes.stored(file), !TerminalSchemes.own.contains(file) else { return nil }
        if let known = cache[file] { return known }
        let made = TerminalSchemes.text(file).flatMap { SchemeColors(file: file, text: $0) }
        cache[file] = .some(made)
        return made
    }

    @MainActor private static var cache: [String: SchemeColors?] = [:]

    /// Nil for a theme without both its background and its text colour.
    init?(file: String, text: String) {
        typealias RGB = ChatPalette.RGB
        let parsed = TerminalTheme.parse(text)
        guard parsed.hasBackground, parsed.hasForeground else { return nil }
        let background = RGB(parsed.theme.background), foreground = RGB(parsed.theme.foreground)
        let palette = parsed.theme.palette.map { $0.map(RGB.init) }
        let dark = background.luminance < 0.5
        func ansi(_ index: Int, _ fallback: RGB) -> RGB { (palette.indices.contains(index) ? palette[index] : nil) ?? fallback }
        func blend(_ amount: Double) -> UIColor { background.mix(foreground, amount).uiColor }
        func wash(_ alpha: Double) -> UIColor { foreground.uiColor.withAlphaComponent(alpha) }
        /// Toward the text until it stands `ratio` to 1 off the background; the text itself when nothing nearer does.
        func legible(_ color: RGB, _ ratio: Double) -> RGB {
            stride(from: 0, through: 1, by: 0.05).lazy.map { color.mix(foreground, $0) }
                .first { $0.contrast(background) >= ratio } ?? foreground
        }
        /// Text on a fill: the scheme's own background or text where one reads there, else black or white.
        func label(on fill: RGB) -> RGB {
            let own = [background, foreground].max { $0.contrast(fill) < $1.contrast(fill) }!
            let plain = [RGB(red: 0, green: 0, blue: 0), RGB(red: 1, green: 1, blue: 1)].max { $0.contrast(fill) < $1.contrast(fill) }!
            return own.contrast(fill) >= 4.5 ? own : plain
        }
        let accent = legible(ansi(4, foreground), 3), chat = legible(ansi(5, foreground), 3)

        var colors: [Role: UIColor] = [
            .canvas: background.uiColor, .groupedRow: blend(0.07), .raisedRow: blend(0.12), .approvalCode: blend(0.04),
            .accent: accent.uiColor, .onAccent: label(on: accent).uiColor,
            .chatAccent: chat.uiColor, .onChatAccent: label(on: chat).uiColor,
            .bubbleUser: chat.uiColor, .bubbleUserText: label(on: chat).uiColor, .bubbleAgent: blend(0.1),
            .hairline: wash(0.18), .thinkingBorder: wash(0.18), .chipBorder: wash(0.12),
            .chipFill: wash(0.14), .faintFill: wash(0.06), .lens: wash(dark ? 0.2 : 0.1),
            .shimmerBase: blend(0.6), .shimmerHighlight: foreground.uiColor,
            .codeInk: foreground.uiColor, .codeKeyword: chat.uiColor, .codeCall: accent.uiColor,
            .codeString: legible(ansi(2, foreground), 3).uiColor, .codeType: legible(ansi(13, foreground), 3).uiColor,
            .codeNumber: legible(ansi(3, foreground), 3).uiColor,
            .codeComment: legible(ansi(8, background.mix(foreground, 0.5)), 3).uiColor,
            .codePanel: blend(0.06), .codePanelBorder: wash(0.1), .codePanelRule: wash(0.08), .codeChip: wash(0.1),
        ]
        let side = UITraitCollection(userInterfaceStyle: dark ? .dark : .light)
        for (role, ratio) in Role.kept {
            colors[role] = legible(RGB(UIColor.catalog(role.rawValue).resolvedColor(with: side)), ratio).uiColor
        }
        self.file = file
        self.dark = dark
        self.colors = colors
    }
}

private extension ChatPalette.RGB {
    init(_ color: UIColor) {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0
        color.getRed(&r, green: &g, blue: &b, alpha: nil)
        self.init(red: r, green: g, blue: b)
    }

    var uiColor: UIColor { UIColor(red: red, green: green, blue: blue, alpha: 1) }
    func contrast(_ other: Self) -> Double { SchemeAudit.ratio((red, green, blue), (other.red, other.green, other.blue)) }
}

/// The schemes the app is drawn in: one chosen for its dark side and one for its light, each nil where the app keeps its
/// own colours (Dispatch's schemes, and one whose background belongs to the other side).
struct AppSchemes: Equatable, Sendable {
    private var dark: SchemeColors?
    private var light: SchemeColors?

    init(dark: SchemeColors? = nil, light: SchemeColors? = nil) {
        self.dark = dark.flatMap { $0.dark ? $0 : nil }
        self.light = light.flatMap { $0.dark ? nil : $0 }
    }

    subscript(dark side: Bool) -> SchemeColors? { side ? dark : light }
}

/// The schemes' colours as a trait of the window (set by `mobileAppearance()`), bridged to SwiftUI's environment as the
/// colour vision is (`ColorVisionTrait`): UIKit and SwiftUI resolve the named colours per view.
struct SchemeColorsTrait: UITraitDefinition {
    static let defaultValue = AppSchemes()
    static let affectsColorAppearance = true
    static let name = "DispatchSchemeColors"
    static let identifier = "yachts.dispatch.mobile.schemeColors"
}

struct SchemeColorsKey: EnvironmentKey {
    static let defaultValue = AppSchemes()
}

extension SchemeColorsKey: UITraitBridgedEnvironmentKey {
    static func read(from traitCollection: UITraitCollection) -> AppSchemes { traitCollection[SchemeColorsTrait.self] }
    static func write(to mutableTraits: inout UIMutableTraits, value: AppSchemes) { mutableTraits[SchemeColorsTrait.self] = value }
}

extension EnvironmentValues {
    var schemeColors: AppSchemes {
        get { self[SchemeColorsKey.self] }
        set { self[SchemeColorsKey.self] = newValue }
    }
}

extension UITraitCollection {
    /// The scheme these traits draw in; nil in the app's own colours (`AppSchemes`).
    var drawnScheme: SchemeColors? { self[SchemeColorsTrait.self][dark: userInterfaceStyle == .dark] }
}

extension UIColor {
    /// The asset catalog's colour alone, whatever the scheme.
    static func catalog(_ name: String) -> UIColor {
        UIColor(named: name, in: .main, compatibleWith: nil) ?? .label
    }

    /// The scheme's colour for `role`, else `own`: for what the app draws in one of the system's colours.
    static func scheme(_ role: SchemeColors.Role, else own: UIColor) -> UIColor {
        UIColor { traits in traits.drawnScheme?[role] ?? own.resolvedColor(with: traits) }
    }

    static func schemed(_ name: String) -> UIColor? { schemed[name] }

    /// One dynamic colour per role, so a name is the same object wherever it is asked for.
    private static let schemed: [String: UIColor] = SchemeColors.Role.allCases.reduce(into: [:]) { colors, role in
        colors[role.rawValue] = scheme(role, else: catalog(role.catalogName))
    }
}

extension Color {
    /// The system's separator, or the scheme's hairline.
    static let separatorLine = Color(uiColor: .scheme(.hairline, else: .separator))
}

extension View {
    /// A system-styled list's or form's rows as the scheme's cards, the system's own without one: on its sections, inside
    /// the list. A row that sets its background itself keeps it, nil too: one marked while it is open passes `marked`.
    func schemeRows(marked: Color? = nil) -> some View { modifier(SchemeRows(marked: marked)) }

    /// A sheet's or pushed screen's list or form on the scheme's canvas; the system's background without one.
    func schemeForm() -> some View { modifier(SchemeForm()) }
}

/// The scheme file chosen for the side this view is drawn on (Settings' dark and light ones); nil for none.
@propertyWrapper
struct SideScheme: DynamicProperty {
    @AppStorage(MobileSettings.terminalSchemeKey) private var dark: String?
    @AppStorage(MobileSettings.terminalSchemeLightKey) private var light: String?
    @Environment(\.colorScheme) private var side
    var wrappedValue: String? { side == .dark ? dark : light ?? dark }
}

/// The scheme drawn here, read in SwiftUI; nil as `UITraitCollection.drawnScheme`.
@propertyWrapper
struct DrawnScheme: DynamicProperty {
    @Environment(\.schemeColors) private var schemes
    @Environment(\.colorScheme) private var side
    var wrappedValue: SchemeColors? { schemes[dark: side == .dark] }
}

// One tree with and without a scheme (never an `if`): choosing one in Settings must not make the screens anew.

private struct SchemeRows: ViewModifier {
    let marked: Color?
    @DrawnScheme private var scheme

    func body(content: Content) -> some View {
        content.listRowBackground(marked ?? (scheme == nil ? nil : Color.groupedRow))
    }
}

private struct SchemeForm: ViewModifier {
    @DrawnScheme private var scheme

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(scheme == nil ? .automatic : .hidden)
            .background(scheme == nil ? Color.clear : Color.canvas)
    }
}
