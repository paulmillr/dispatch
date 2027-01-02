import SwiftUI

/// The quick messages in the composer's footer, which has no row of its own for them: as many as its width has room for.
enum QuickMessages {
    static let screens: [Screen] = [
        Screen("Q1-footer", group: "quick", "Quick messages in the composer's footer") { window() },
        Screen("Q1b-footer-more", group: "quick", "More of them than fit: the rest in a menu") {
            window(width: 560, messages: ["Work on this", "Run the tests and fix them", "Swarm it", "TL;DR"])
        },
        Screen("Q1c-footer-narrow", group: "quick", "A narrow pane: the menu alone") { window(width: 400) },
    ]

    private static func window(width: CGFloat = 720, messages: [String] = ["Work on this", "Swarm it", "TL;DR"]) -> some View {
        DispatchWindow(width: width, height: 440, sidebar: nil) {
            Pane(strip: StripModel(tabs: [TabItem(title: "Fix the invoice rounding", activity: .finished, shortcut: 1, selected: true)],
                                   mode: .chat, agent: true, titleRow: true)) {
                ChatPane(items: Sample.chat, composer: ComposerModel(quickMessages: messages)).frame(width: width)
            }
        }
    }
}
