import DispatchCore
import SwiftUI
import UIKit

/// The app's appearance: what Settings writes to `UserDefaults.standard` under `appearance` (`system`, `dark`,
/// `light`; dark by default, as the mockup draws the app). The root applies it live (`mobileAppearance()`); every colour
/// follows from the scheme (`MobileColors`, the asset catalog's light and dark variants).
enum MobileAppearance: String, CaseIterable, Sendable {
    case system, dark, light

    static let key = "appearance"
    static let fallback = MobileAppearance.dark

    init(stored: String?) {
        self = stored.flatMap(Self.init(rawValue:)) ?? Self.fallback
    }

    /// The scheme the root asks for; nil follows the system.
    var colorScheme: ColorScheme? {
        switch self { case .system: nil; case .dark: .dark; case .light: .light }
    }

    /// Whether the app is dark now: its own choice, or for System the phone's side (the scene's, which the window's
    /// override does not reach).
    @MainActor var isDark: Bool {
        switch self {
        case .dark: return true
        case .light: return false
        case .system:
            let scene = UIApplication.shared.connectedScenes.lazy.compactMap { $0 as? UIWindowScene }.first
            return scene?.traitCollection.userInterfaceStyle != .light
        }
    }

    var interfaceStyle: UIUserInterfaceStyle {
        switch self { case .system: .unspecified; case .dark: .dark; case .light: .light }
    }
}

extension View {
    /// The root's appearance from the `appearance` default, updated the moment it changes.
    func mobileAppearance(defaults: UserDefaults = .standard) -> some View {
        modifier(MobileAppearanceModifier(defaults: defaults))
    }
}

private struct MobileAppearanceModifier: ViewModifier {
    @AppStorage private var stored: String
    /// Chat's font, size and line spacing and the terminal's font (`ChatTypography`), read where Settings saves them.
    @AppStorage private var chatFont: String
    @AppStorage private var chatSize: String
    @AppStorage private var terminalFont: String
    @AppStorage private var lineSpacing: String
    /// Colorblind-friendly: the change colours follow it (`ColorVisionTrait`).
    @AppStorage private var colorVision: String
    /// The schemes of the dark and the light side, whose colours the app takes (`SchemeColors`).
    @AppStorage private var darkScheme: String?
    @AppStorage private var lightScheme: String?
    private let defaults: UserDefaults

    init(defaults: UserDefaults) {
        _stored = AppStorage(wrappedValue: MobileAppearance.fallback.rawValue, MobileAppearance.key, store: defaults)
        _chatFont = AppStorage(wrappedValue: ChatFontChoice.system.rawValue, MobileSettings.chatFontKey, store: defaults)
        _chatSize = AppStorage(wrappedValue: ChatTextSize.standard.rawValue, MobileSettings.chatTextSizeKey, store: defaults)
        _terminalFont = AppStorage(wrappedValue: TerminalFont.sourceCodePro.name, MobileSettings.terminalFontKey, store: defaults)
        _lineSpacing = AppStorage(wrappedValue: LineSpacing.normal.rawValue, MobileSettings.lineSpacingKey, store: defaults)
        _colorVision = AppStorage(wrappedValue: ColorVision.typical.rawValue, MobileSettings.colorVisionKey, store: defaults)
        _darkScheme = AppStorage(MobileSettings.terminalSchemeKey, store: defaults)
        _lightScheme = AppStorage(MobileSettings.terminalSchemeLightKey, store: defaults)
        self.defaults = defaults
    }

    func body(content: Content) -> some View {
        let appearance = MobileAppearance(stored: stored)
        let vision = ColorVision(rawValue: colorVision) ?? .typical
        let schemes = AppSchemes(dark: SchemeColors.current(file: darkScheme),
                                 light: SchemeColors.current(file: lightScheme ?? darkScheme))
        let typography = ChatTypography(font: ChatFontChoice(rawValue: chatFont) ?? .system, size: ChatTextSize(rawValue: chatSize) ?? .standard,
                                        terminalFont: TerminalFont.named(terminalFont),
                                        lineSpacing: LineSpacing(rawValue: lineSpacing) ?? .normal)
        content
            .environment(\.chatTypography, typography)
            .environment(\.colorVision, vision)
            .environment(\.schemeColors, schemes)
            .preferredColorScheme(appearance.colorScheme)
            // The window too: going back to System must clear the override `preferredColorScheme` left on it, and UIKit
            // presentations (alerts, menus, the share sheet) read the window's style.
            .background(MobileWindowStyle(style: appearance.interfaceStyle, vision: vision, schemes: schemes, defaults: defaults)
                .allowsHitTesting(false).accessibilityHidden(true))
    }
}

/// Sets the hosting window's `overrideUserInterfaceStyle` and the colour traits (`ColorVisionTrait`, `SchemeColorsTrait`).
private struct MobileWindowStyle: UIViewRepresentable {
    let style: UIUserInterfaceStyle
    let vision: ColorVision
    let schemes: AppSchemes
    let defaults: UserDefaults

    final class Probe: UIView {
        static let tint = UIColor.dispatch("AccentColor")
        private weak var tinted: UIWindow?
        var style: UIUserInterfaceStyle = .unspecified { didSet { apply() } }
        var vision = ColorVision.typical { didSet { apply() } }
        var schemes = AppSchemes() { didSet { apply() } }
        private let defaults: UserDefaults
        private var active: (any NSObjectProtocol)?

        init(defaults: UserDefaults) {
            self.defaults = defaults
            super.init(frame: .zero)
            // The app turned light or dark: the open terminals take that side's scheme. Not in the background, where iOS
            // turns the app both ways for the app switcher's pictures: what changed there is taken on coming back.
            registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (probe: Probe, _: UITraitCollection) in
                if UIApplication.shared.applicationState != .background { probe.restyle() }
            }
            active = NotificationCenter.default.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil,
                                                            queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.restyle() }
            }
        }

        required init?(coder: NSCoder) { fatalError("not from a nib") }

        isolated deinit { if let active { NotificationCenter.default.removeObserver(active) } }

        /// A terminal already in its side's style takes nothing (`TerminalPresence.restyle`).
        private func restyle() { NotificationCenter.default.post(name: TerminalStyle.changed, object: defaults) }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            apply()
        }
        func apply() {
            guard let window else { return }
            if window.overrideUserInterfaceStyle != style { window.overrideUserInterfaceStyle = style }
            // Reading an override that was never set raises: ask whether there is one first.
            if !window.traitOverrides.contains(ColorVisionTrait.self) || window.traitOverrides[ColorVisionTrait.self] != vision {
                window.traitOverrides[ColorVisionTrait.self] = vision
            }
            if !window.traitOverrides.contains(SchemeColorsTrait.self) || window.traitOverrides[SchemeColorsTrait.self] != schemes {
                window.traitOverrides[SchemeColorsTrait.self] = schemes
            }
            // UIKit's tint (menus, alerts, the terminal's selection) in the app's accent.
            if tinted !== window {
                tinted = window
                window.tintColor = Self.tint
            }
        }
    }

    func makeUIView(context: Context) -> Probe {
        let probe = Probe(defaults: defaults)
        probe.style = style
        probe.vision = vision
        probe.schemes = schemes
        return probe
    }

    func updateUIView(_ probe: Probe, context: Context) {
        probe.style = style
        probe.vision = vision
        probe.schemes = schemes
    }
}

/// A system font of `size` points at the default content size that scales with Dynamic Type as `style` does: for the
/// mockup's sizes that are no text style (14, 13.5, 24 points). Sizes that are a text style use it directly.
struct ScaledSystemFont: ViewModifier {
    @ScaledMetric private var size: CGFloat
    private let weight: Font.Weight
    private let design: Font.Design

    init(size: CGFloat, weight: Font.Weight, design: Font.Design, relativeTo style: Font.TextStyle) {
        _size = ScaledMetric(wrappedValue: size, relativeTo: style)
        self.weight = weight
        self.design = design
    }

    func body(content: Content) -> some View {
        content.font(.system(size: size, weight: weight, design: design))
    }
}

extension View {
    func scaledFont(_ size: CGFloat, weight: Font.Weight = .regular, design: Font.Design = .default,
                    relativeTo style: Font.TextStyle = .body) -> some View {
        modifier(ScaledSystemFont(size: size, weight: weight, design: design, relativeTo: style))
    }
}

extension EnvironmentValues {
    /// Forces Reduce Motion on or off below this point (tests and previews); nil follows the system setting.
    @Entry var reduceMotionOverride: Bool? = nil
    /// The moment the looping animations draw (tests render chosen instants instead of sampling the clock); nil: now.
    @Entry var animationDateOverride: Date? = nil
}

/// Reduce Motion as the views read it: the system setting unless `reduceMotionOverride` says otherwise.
@propertyWrapper
struct ReduceMotion: DynamicProperty {
    @Environment(\.accessibilityReduceMotion) private var system
    @Environment(\.reduceMotionOverride) private var override
    var wrappedValue: Bool { override ?? system }
}

extension DynamicTypeSize {
    /// `value` scaled for this size as `style` scales (for metrics capped below the environment's size).
    func scaled(_ value: CGFloat, relativeTo style: UIFont.TextStyle) -> CGFloat {
        UIFontMetrics(forTextStyle: style)
            .scaledValue(for: value, compatibleWith: UITraitCollection(preferredContentSizeCategory: UIContentSizeCategory(self)))
    }
}

extension View {
    /// The glass key capsule of the terminal (M6a) and of the composer's key row (M5e): keys flush in one interactive
    /// glass capsule. Its labels grow with the text up to the first accessibility size; beyond, a long press shows the
    /// large content viewer.
    func keyCapsule(height: CGFloat) -> some View {
        padding(.horizontal, 4)
            .frame(height: height)
            .glassEffect(.regular.interactive(), in: .capsule)
            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
            .accessibilityShowsLargeContentViewer()
    }

    /// Text that wraps onto as many lines as it needs (paths, short labels) and takes its width first in a row: never
    /// cut off at the larger text sizes. At the default size these are one line.
    func fittingLine(_ lines: Int? = nil) -> some View {
        lineLimit(lines).fixedSize(horizontal: false, vertical: true).layoutPriority(1)
    }
}

/// The keys of a key capsule: no pressed shading beyond the glass's own, so they sit flush in it.
struct KeyCapsuleButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.opacity(configuration.isPressed ? 0.55 : 1)
    }
}
