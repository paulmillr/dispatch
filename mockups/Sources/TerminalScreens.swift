import SwiftUI

// Terminal: its screen, search, and the key capsule's menu.

/// The dev tab's terminal: Source Code Pro 12 in the Dispatch scheme's colours, on black in both appearances.
struct TerminalMock: View {
    /// A line as runs of text and colour (nil: the foreground); the last one ends in the cursor.
    struct Line {
        var runs: [(String, Color?)]
        var cursor = false
        static let prompt = Line(runs: [], cursor: true)
    }
    static let dim = Color(white: 0.42), blue = Color(red: 0.49, green: 0.70, blue: 0.93), green = Color(red: 0.49, green: 0.83, blue: 0.63), yellow = Color(red: 0.89, green: 0.74, blue: 0.44)
    static func hmr(_ time: String, _ path: String) -> Line { Line(runs: [("  " + time + " ", dim), ("hmr ", green), ("update " + path, nil)]) }
    static let dev: [Line] = [
        Line(runs: [("~/src/app", green), (" $ pnpm dev", nil)]), Line(runs: [(" ", nil)]),
        Line(runs: [("  vite", green), (" v6.1.0  ready in ", nil), ("412", yellow), (" ms", nil)]),
        Line(runs: [("  ➜  ", dim), ("Local:   ", nil), ("http://localhost:5173/", blue)]),
        Line(runs: [("  ➜  ", dim), ("Network: ", nil), ("http://10.0.0.12:5173/", blue)]), Line(runs: [(" ", nil)]),
        hmr("09:37:40", "src/theme.ts"), hmr("09:37:41", "src/components/Sidebar.tsx"), hmr("09:38:02", "src/theme.ts"),
        Line(runs: [("  09:38:09 ", dim), ("[vite] ", nil), ("warning", yellow), (": src/theme.ts has no default export", nil)]),
        hmr("09:38:12", "src/components/Toggle.tsx"), .prompt,
    ]
    var lines = Self.dev
    var highlight: String? = nil
    /// From the pane's top, as a terminal that has not filled its screen.
    var top = false
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !top { Spacer() }
            ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                HStack(spacing: 0) {
                    Text(attributed(line)).font(.terminal(12)).fixedSize(horizontal: false, vertical: true)
                    if line.cursor { Rectangle().strokeBorder(Color.primary, lineWidth: 1).frame(width: 7.2, height: 14) }
                }
            }
            if top { Spacer() }
        }
        .padding(.horizontal, 10).padding(.vertical, 8)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: top ? .topLeading : .bottomLeading)
        .background(Color.black)
        .environment(\.colorScheme, .dark)
    }

    private func attributed(_ line: Line) -> AttributedString {
        var text = line.runs.reduce(into: AttributedString()) { text, run in
            var part = AttributedString(run.0); part.foregroundColor = run.1 ?? Color(white: 0.85); text += part
        }
        if let highlight, let range = text.range(of: highlight) {
            text[range].backgroundColor = Self.yellow; text[range].foregroundColor = .black
        }
        return text
    }
}

/// T1: search. The key bar becomes a search bar; matches light up; the arrows step; the count sits in the field.
struct TerminalSearchScreen: View {
    var body: some View {
        NavigationStack {
            TerminalMock(highlight: "theme.ts")
                .safeAreaBar(edge: .bottom) {
                    HStack(spacing: 8) {
                        HStack(spacing: 8) {
                            Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                            Text("theme.ts").font(.terminal(16)).lineLimit(1).fixedSize()
                            Spacer(minLength: 4)
                            Text("2 of 3").font(.subheadline).monospacedDigit().foregroundStyle(.secondary).fixedSize()
                            Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                        }
                        .padding(.horizontal, 14).frame(height: 44)
                        .glassEffect(.regular.interactive(), in: Capsule())
                        HStack(spacing: 0) {
                            Image(systemName: "chevron.up").frame(width: 36, height: 44)
                            Image(systemName: "chevron.down").frame(width: 36, height: 44)
                        }
                        .font(.body.weight(.semibold))
                        .glassEffect(.regular.interactive(), in: Capsule())
                        Text("Done").font(.body.weight(.semibold)).foregroundStyle(Color.dispatchPink).fixedSize()
                            .padding(.horizontal, 12).frame(height: 44).glassEffect(.regular.interactive(), in: Capsule())
                    }
                    .environment(\.colorScheme, .dark)
                    .padding(.horizontal, 12).padding(.bottom, 4)
                }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { CapsuleTabHeader(title: "dev", subtitle: AnyView(TabSubtitle(shell: "pnpm")), state: ModeButtonState(shown: .terminal, agent: false)) }
        }
    }
}

/// T2: the key capsule's menu.
struct TerminalMenuScreen: View {
    var body: some View {
        NavigationStack {
            TerminalMock()
                .safeAreaBar(edge: .bottom) { KeyBar(menuOpen: true) }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { CapsuleTabHeader(title: "dev", subtitle: AnyView(TabSubtitle(shell: "pnpm")), state: ModeButtonState(shown: .terminal, agent: false)) }
        }
        .overlay(alignment: .bottomTrailing) {
            MenuMock(groups: [
                [.init(title: "Search", symbol: "magnifyingglass"), .init(title: "Paste", symbol: "doc.on.clipboard"), .init(title: "Select all", symbol: "selection.pin.in.out")],
                [.init(title: "Clear screen", symbol: "clear", note: "⌘K on a keyboard"), .init(title: "Reset terminal", symbol: "arrow.counterclockwise")],
            ]).padding(.trailing, 12).padding(.bottom, 6)
        }
    }
}
