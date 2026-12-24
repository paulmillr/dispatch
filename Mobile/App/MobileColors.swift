import SwiftUI
import UIKit

/// The iPhone app's named colours (Assets.xcassets), as the mockup fixes them: dark (M-screens) and light (L1a, L2a).
/// Every colour a view draws comes from here or from the system's semantic colours (labels, fills, separators); no
/// view spells out a dark-only value. A terminal scheme other than Dispatch's own redraws them (`SchemeColors`).
/// `MobileColorTests` checks the pairs the mockup states (contrast) in both schemes.
extension Color {
    /// The desktop pink: the app tint and the call to action, the same in light and dark. In a scheme its blue.
    static let dispatchPink = Color(uiColor: .dispatch("AccentColor"))
    /// Chat's own marks (Send, Allow, the working spark, the caret, conversation mode): the pink too. In a scheme its
    /// magenta, as the bubbles are.
    static let chatAccent = Color(uiColor: .dispatch("ChatAccent"))
    static let onChatAccent = Color(uiColor: .dispatch("OnChatAccent"))
    /// The gutter dots, the same in light and dark: blue unread (as Mail), amber working.
    static let stateUnread = Color("StateUnread")
    static let stateWorking = Color("StateWorking")
    /// The green status dot of a connected host (M1f).
    static let stateConnected = Color("StateFinished")
    /// Chat bubbles: a deeper pink with white text in light (L2a), the desktop pink with dark text in dark (M4a);
    /// the agent's in the Messages grey with the primary label. The light pink is #BF3BBF, not the mockup's #C94FC9,
    /// which fails 4.5:1 against white text.
    static let bubbleUser = Color(uiColor: .dispatch("BubbleUser"))
    static let bubbleUserText = Color(uiColor: .dispatch("BubbleUserText"))
    static let bubbleAgent = Color(uiColor: .dispatch("BubbleAgent"))

    /// The screens' background: the system grouped grey #F2F2F7 in light (L1a), black in dark.
    static let canvas = Color(uiColor: .dispatch("Canvas"))
    /// Inset grouped cards and their rows (M2b, M4d, M5b, the queue): white in light, #1C1C1E in dark.
    static let groupedRow = Color(uiColor: .dispatch("GroupedRow"))
    /// The cards of sheets and pushed details (M5b's steps and facts, M9a's pickers): white in light, #2C2C2E in dark.
    static let raisedRow = Color(uiColor: .dispatch("RaisedRow"))
    /// Hairlines between rows and around cards.
    static let hairline = Color(uiColor: .dispatch("Hairline"))
    /// The thinking row's top edge (M5a), under the accent scan.
    static let thinkingBorder = Color(uiColor: .dispatch("ThinkingBorder"))
    /// The approval's mono command block (M4b): a slightly darker grey than the agent's bubble.
    static let approvalCode = Color(uiColor: .dispatch("ApprovalCode"))
    /// Text on the pink (Allow, the call to action, the send arrow): dark in both schemes.
    static let onAccent = Color(uiColor: .dispatch("OnAccent"))
    /// The faint disc and note backgrounds (M1d's disc, thread notes).
    static let faintFill = Color(uiColor: .dispatch("FaintFill"))
    /// Grey chips and round buttons (approval chips, the disclosure button) and their edge.
    static let chipFill = Color(uiColor: .dispatch("ChipFill"))
    static let chipBorder = Color(uiColor: .dispatch("ChipBorder"))
    /// The amber of text (M4c's banner, the tmux version warning): the state amber in dark, a darker amber that reads
    /// on the light canvas.
    static let caution = Color(uiColor: .dispatch("Caution"))
    /// A plan limit past 80% (the working row's `ChatLimitsLine`): an orange in light, where `caution` reads brown at
    /// caption size; `caution`'s amber in dark.
    static let limitCaution = Color(uiColor: .dispatch("LimitCaution"))
    /// Close space, failed steps, removed lines.
    static let destructive = Color(uiColor: .dispatch("Destructive"))
    /// Added lines and patch steps; removed lines (`destructive` outside changes). In colorblind mode that vision's
    /// (`UIColor.change`).
    static let added = Color(uiColor: CodePalette.added)
    static let removed = Color(uiColor: CodePalette.removed)
    /// The commit graph's lanes: the current branch a vivid green, merged branches slate.
    static let graphCurrent = Color(uiColor: .dispatch("GraphCurrent"))
    static let graphMerged = Color(uiColor: .dispatch("GraphMerged"))
    /// The thinking word's shimmer: its grey and the sweeping light.
    static let shimmerBase = Color(uiColor: .dispatch("ShimmerBase"))
    static let shimmerHighlight = Color(uiColor: .dispatch("ShimmerHighlight"))
    /// The glass lens on a selected segment (the tab's capsule, the switcher's current tab), and on the pink.
    static let lens = Color(uiColor: .dispatch("Lens"))
    static let lensOnTint = Color("LensOnTint")
    /// The arrow cluster's keys (M6a), always over the dark terminal.
    static let terminalKey = Color("TerminalKey")
    /// The code palette's type purple: renamed files' status letter, Pi's mark, types in code.
    static let codeType = Color(uiColor: .dispatch("CodeType"))
}

extension UIColor {
    /// A named colour, resolved per trait collection when drawn: the catalog's, or the terminal scheme's where it gives
    /// one (`SchemeColors.Role`).
    static func dispatch(_ name: String) -> UIColor { schemed(name) ?? catalog(name) }

    /// `self` at `alpha` in every appearance (`withAlphaComponent` of a dynamic colour, kept dynamic).
    func dynamic(alpha: CGFloat) -> UIColor {
        UIColor { traits in self.resolvedColor(with: traits).withAlphaComponent(alpha) }
    }
}
