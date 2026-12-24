import SwiftUI
import UIKit

/// Covers the window while the app is in the background and a screen with secrets shows (`privacyCovered`: Import key,
/// New and Edit host, a login's questions), so the picture iOS takes for the app switcher, and keeps on disk, has none of
/// it. The cover is a window of its own above the app's, sheets and alerts included. It comes as the scene enters the
/// background, which is before that picture, and never while the app is only inactive: Face ID, a permission question or
/// Control Center would flash it.
@MainActor
final class PrivacyCover: NSObject {
    static let shared = PrivacyCover()

    /// The secret screens showing now.
    private var screens: Set<UUID> = []
    private var covers: [ObjectIdentifier: UIWindow] = [:]

    /// From launch on (`MobileAppDelegate`). Selectors, not blocks or async notifications: the cover must be up when the
    /// notification returns.
    func start() {
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(entered), name: UIScene.didEnterBackgroundNotification, object: nil)
        center.addObserver(self, selector: #selector(leaving), name: UIScene.willEnterForegroundNotification, object: nil)
        center.addObserver(self, selector: #selector(leaving), name: UIScene.didDisconnectNotification, object: nil)
    }

    /// One can come up in the background too (a reconnect that asks): iOS may take its picture again there.
    func shows(_ screen: UUID) {
        screens.insert(screen)
        for case let scene as UIWindowScene in UIApplication.shared.connectedScenes where scene.activationState == .background { cover(scene) }
    }

    func hides(_ screen: UUID) { screens.remove(screen) }

    @objc private func entered(_ notification: Notification) {
        if let scene = notification.object as? UIWindowScene { cover(scene) }
    }

    @objc private func leaving(_ notification: Notification) {
        if let scene = notification.object as? UIWindowScene { uncover(scene) }
    }

    func cover(_ scene: UIWindowScene) {
        guard !screens.isEmpty, covers[ObjectIdentifier(scene)] == nil else { return }
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.overrideUserInterfaceStyle = scene.keyWindow?.rootViewController?.traitCollection.userInterfaceStyle ?? .unspecified
        window.rootViewController = UIHostingController(rootView: PrivacyCoverView())
        window.isHidden = false
        window.layoutIfNeeded()
        covers[ObjectIdentifier(scene)] = window
    }

    func uncover(_ scene: UIWindowScene) {
        covers.removeValue(forKey: ObjectIdentifier(scene))?.isHidden = true
    }

    func covers(_ scene: UIWindowScene) -> Bool { covers[ObjectIdentifier(scene)] != nil }
}

private struct PrivacyCoverView: View {
    var body: some View {
        Image(systemName: "lock.fill")
            .font(.largeTitle)
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(uiColor: .systemBackground))
            .ignoresSafeArea()
            .accessibilityHidden(true)
    }
}

extension View {
    /// This screen shows secrets: the app switcher's picture is covered while it is up.
    func privacyCovered() -> some View { modifier(PrivacyCovered()) }
}

private struct PrivacyCovered: ViewModifier {
    @State private var id = UUID()

    func body(content: Content) -> some View {
        content
            .onAppear { PrivacyCover.shared.shows(id) }
            .onDisappear { PrivacyCover.shared.hides(id) }
    }
}
