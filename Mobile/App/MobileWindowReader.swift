import SwiftUI
import UIKit

/// Generic non-interactive UIView probe that measures a window/layout value after layout and reports changes async.
struct MobileLayoutProbe<Value: Equatable>: UIViewRepresentable {
    let measure: (UIView, UIWindow) -> Value?
    let changed: (Value) -> Void

    func makeUIView(context: Context) -> Probe {
        let probe = Probe()
        probe.isUserInteractionEnabled = false
        return probe
    }

    func updateUIView(_ probe: Probe, context: Context) {
        probe.measure = measure
        probe.changed = changed
        probe.report()
    }

    final class Probe: UIView {
        var measure: ((UIView, UIWindow) -> Value?)?
        var changed: ((Value) -> Void)?
        private var last: Value?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            report()
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            report()
        }

        func report() {
            guard let window, let value = measure?(self, window), value != last else { return }
            last = value
            // After this layout pass: the split's state changes with it, not during SwiftUI's update.
            DispatchQueue.main.async { [weak self] in self?.changed?(value) }
        }
    }
}

/// The window's size, from UIKit: what the split decides on (`MobileSplit.applies`). SwiftUI's geometry of the root
/// shrinks with the software keyboard even under `ignoresSafeArea()` (an iPad in landscape measured 1210 × 374 with it
/// up, under the split's 600 points), which folded the split away while the user typed: the tab was rebuilt, the
/// composer lost focus and the keyboard went down again. The window's bounds change with rotation, Split View and
/// Stage Manager resizes, never with the keyboard. Reported after the layout pass that changed it, once per change.
struct MobileWindowReader: View {
    private struct Metrics: Equatable { let size: CGSize; let island: CGFloat }
    /// The window's size, and the depth of the Dynamic Island or notch (`MobileLandscape.island`).
    let changed: (CGSize, CGFloat) -> Void

    var body: some View {
        MobileLayoutProbe<Metrics>(
            measure: { _, window in
                guard window.bounds.width > 0 else { return nil }
                return Metrics(size: window.bounds.size, island: MobileLandscape.island(window.safeAreaInsets))
            },
            changed: { changed($0.size, $0.island) }
        )
    }
}
