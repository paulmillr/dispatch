import SwiftUI

// The mode button (`TabModeButton`), the Mac strip's on the phone: its states, as the header (TitleCapsule.swift)
// draws it, and the terminal's key capsule. Chat shown: the Chat capsule filled in the accent. An
// agent's tab in Terminal: the capsule's outline (where the tab would go). A shell's tab in Terminal: the folder's.
// Files shown: the folder filled. A tap opens the modes menu.

enum ModeShown { case terminal, chat, files }

/// What the button draws (`ModeSwitchState.glyph` and `.lit` on the Mac).
struct ModeButtonState {
    let shown: ModeShown
    /// An agent runs or ran in the tab.
    let agent: Bool
    /// On Files, the mode shown: the button's glyph names it (Files' modes are in its menu, `TabModeButton`).
    var filesMode: FilesTabMode = .files
    var symbol: String {
        switch shown {
        case .chat: "dispatch.chat"
        case .files: filesMode.symbol
        case .terminal: agent ? "dispatch.chat" : "folder"
        }
    }
    var lit: Bool { shown != .terminal }
    /// The glyph as drawn: filled when lit, where the symbol has a filled form (`TabModeButton.filled`).
    var drawn: String { lit ? Self.filled(symbol) : symbol }

    static func filled(_ symbol: String) -> String {
        if symbol.hasPrefix("dispatch.") { return symbol + ".fill" }
        return UIImage(systemName: symbol + ".fill") == nil ? symbol : symbol + ".fill"
    }
}

/// The key capsule (`TerminalKeyCapsule`): Ctrl, Esc, Tab, Alt, the d-pad, the menu, the keyboard.
struct KeyBar: View {
    /// The menu's key while its menu is open.
    var menuOpen = false
    var body: some View {
        HStack(spacing: 0) {
            ForEach(["Ctrl", "Esc", "Tab", "Alt"], id: \.self) { k in
                Text(k).font(.callout.monospaced()).frame(maxWidth: .infinity)
            }
            dpad.frame(width: 22, height: 22).frame(maxWidth: .infinity)
            Image(systemName: "ellipsis").font(.system(size: 17)).foregroundStyle(menuOpen ? Color.dispatchPink : .primary).frame(maxWidth: .infinity)
            Image(systemName: "keyboard").font(.system(size: 17)).frame(maxWidth: .infinity)
        }
        .frame(height: 52).padding(.horizontal, 8)
        .glassEffect(.regular, in: Capsule())
        // Over the terminal, dark in both appearances.
        .environment(\.colorScheme, .dark)
        .padding(.horizontal, 12).padding(.bottom, 4)
    }

    /// `TerminalDPadGlyph`: four rings in a cross around a dot.
    private var dpad: some View {
        Canvas { context, size in
            let s = size.width / 22
            for (x, y) in [(11.0, 4.5), (11, 17.5), (4.5, 11), (17.5, 11)] {
                context.stroke(Path(ellipseIn: CGRect(x: (x - 2.6) * s, y: (y - 2.6) * s, width: 5.2 * s, height: 5.2 * s)), with: .foreground, lineWidth: 1.6 * s)
            }
            context.fill(Path(ellipseIn: CGRect(x: 9.8 * s, y: 9.8 * s, width: 2.4 * s, height: 2.4 * s)), with: .foreground)
        }
    }
}

/// The mode button as the app draws it (`TabModeButton`): a bar item, its glyph filled in the accent while Chat or Files
/// shows, the outline in the label colour in Terminal (naming where the tab would go). A tap opens the modes menu.
struct ModeToggle: View {
    let state: ModeButtonState
    var body: some View {
        Menu {} label: {
            Label { Text("Mode") } icon: { Image(symbol: state.drawn) }
        }
        .tint(state.lit ? Color.dispatchPink : Color.primary)
    }
}
