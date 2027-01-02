import SwiftUI

/// A commit's file beside the log (iPad) or over it (phone): its diff, and Source for the whole file.
struct CommitDiff: View {
    private static let lines: [(Int, Character, String)] = [
        (1, " ", "import { NavLink } from \"react-router\";"),
        (2, "-", "import { useSettings } from \"../settings\";"),
        (2, "+", "import { ThemeToggle } from \"./ThemeToggle\";"),
        (3, "+", "import { useTheme } from \"../theme\";"),
        (4, " ", ""),
        (5, " ", "export function Sidebar({ spaces }: SidebarProps) {"),
        (6, "-", "  const { theme } = useSettings();"),
        (6, "+", "  const { theme, setTheme } = useTheme();"),
        (7, " ", "  return ("),
        (8, "-", "    <nav className={`sidebar sidebar-${theme}`}>"),
        (8, "+", "    <nav className=\"sidebar\" data-theme={theme}>"),
        (9, " ", "      <ul>"),
        (10, " ", "        {spaces.map((space) => ("),
        (11, "-", "          <li key={space.id} className={space.unread ? \"unread\" : \"\"}>"),
        (12, "-", "            <NavLink to={space.path} end>"),
        (13, "-", "              {space.unread && <span className=\"dot\" />}"),
        (11, "+", "          <li key={space.id}>"),
        (12, "+", "            <NavLink"),
        (13, "+", "              to={space.path}"),
        (14, "+", "              className={({ isActive }) =>"),
        (16, "+", "              }"),
        (17, "+", "            >"),
        (18, " ", "              {space.name}"),
        (19, " ", "            </NavLink>"),
        (23, "+", "      <footer className=\"sidebar-footer\">"),
        (24, "+", "        <ThemeToggle value={theme} onChange={setTheme} />"),
        (25, "+", "      </footer>"),
        (26, " ", "    </nav>"),
    ]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text("@@ -1,20 +1,28 @@").foregroundStyle(.secondary).padding(.horizontal, 12).padding(.vertical, 6)
                ForEach(Array(Self.lines.enumerated()), id: \.offset) { _, line in
                    let tint: Color = line.1 == "+" ? .added : line.1 == "-" ? .destructive : .clear
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        Text("\(line.0)").foregroundStyle(.tertiary).frame(width: 26, alignment: .trailing)
                        Text(String(line.1)).foregroundStyle(tint == .clear ? Color.secondary : tint)
                        Text(line.2).lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 8).frame(height: 20)
                    .background(tint.opacity(0.13))
                }
            }
            .font(.system(size: 13, design: .monospaced))
        }
    }

    static var modes: some View {
        HStack {
            Picker("Show", selection: .constant(0)) { Text("Diff").tag(0); Text("Source").tag(1) }.pickerStyle(.segmented).frame(width: 150)
            Spacer()
        }
        .padding(.horizontal, 16).padding(.bottom, 4)
    }
}

/// C2c: a commit's file in a sheet over the log; a drag closes it, a swipe goes to the next file.
struct CommitFileScreen: View {
    var body: some View {
        HybridCommitsScreen(open: "c81a2f4").sheet(isPresented: .constant(true)) {
            VStack(spacing: 0) {
                PaneHeader(title: "Sidebar.tsx") {
                    Text("1 of 4 · src/components · M · +14 −6")
                } trailing: {
                    BarButton(symbol: "ellipsis"); BarButton(symbol: "xmark")
                }
                .padding(.top, 18)
                CommitDiff()
                CommitDiff.modes.padding(.top, 8)
            }
            .background(Color.canvas)
            .presentationDetents([.large]).presentationDragIndicator(.visible).presentationBackground(Color.canvas)
        }
    }
}
