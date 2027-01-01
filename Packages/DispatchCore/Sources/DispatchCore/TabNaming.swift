import Foundation

/// Shared automatic tab-naming rules used by both the Mac (`TerminalTab` / `ContainerTab`) and iOS (`MobileTab` / `ChatConversations`).
public enum TabNaming {
    /// What a multiplexer names an agent Dispatch's typed launcher started (`claude` in a Dispatch shell on an SSH
    /// host runs `dispatch-helper launch claude`; tmux's automatic rename, and the helper's own terminals by its
    /// path, name it after that program): it says nothing about the tab. The Mac and the phone show the agent's.
    public static let launcher = "dispatch-helper"

    /// A name as shown: the agent's in place of the launcher's, and Antigravity's title ("⚑ 1 needs you · Antigravity
    /// CLI · Harbour plans") and Grok's ("Harbour plans - grok", while it works "⠹ - Responding - Harbour plans - grok")
    /// as the conversation it names.
    public static func shown(_ name: String, agent: String?) -> String {
        if let title = name.range(of: "Antigravity CLI · ") {
            let conversation = name[title.upperBound...].trimmingCharacters(in: .whitespaces)
            if !conversation.isEmpty { return conversation }
        }
        if let conversation = grokTitle(name) { return conversation }
        guard let agent, isLauncher(name) else { return name }
        return agent
    }

    /// The conversation in Grok's terminal title, without the mark that turns and what it does now; nil for another title
    /// and for one that names no conversation.
    private static func grokTitle(_ name: String) -> String? {
        guard name.hasSuffix(" - grok") else { return nil }
        var parts = name.dropLast(" - grok".count).components(separatedBy: " - ")
        if let mark = parts.first, mark.count == 1, let first = mark.first, !first.isLetter, !first.isNumber {
            parts.removeFirst(min(2, parts.count))
        }
        let conversation = parts.joined(separator: " - ").trimmingCharacters(in: .whitespaces)
        return conversation.isEmpty ? nil : conversation
    }

    /// Whether a name is the launcher's (its path's last part, as a helper terminal's title has it).
    public static func isLauncher(_ name: String) -> Bool {
        (name.trimmingCharacters(in: .whitespaces) as NSString).lastPathComponent == launcher
    }

    /// Whether a window's name is the user's: renamed, but not to its agent's own name (`agent`), which a launch from
    /// the phone gives its new window (`launch.names`: tmux's `new-window -n claude`) and which
    /// tmux reports as a rename like any other. Such a tab still follows its conversation's title.
    public static func named(_ name: String, renamed: Bool, agent: String?) -> Bool {
        renamed && name != agent
    }

    /// A numbered tab's name from its focused pane, on the Mac and the phone alike: the pane's own title (the agent's
    /// in place of the launcher's) unless it names the folder (a shell at its prompt) or only repeats the tab's name;
    /// else the folder; else the tab's name.
    public static func paneLabel(_ title: String, folder: String?, directory: String, tab name: String, agent: String?) -> String {
        let title = shown(title.trimmingCharacters(in: .whitespaces), agent: agent)
        if !title.isEmpty, title != name, !titleNamesDirectory(title, directory) { return title }
        return folder ?? (title.isEmpty ? name : title)
    }

    /// The agent the names around a bound process give (its executable, its pane's title, its window's): claude, codex,
    /// pi, agy (Antigravity) or grok, else "agent". The topology says an agent runs, not which; Chat's binding names it exactly.
    public static func agent(named names: [String?]) -> String {
        for name in names.compactMap({ $0?.lowercased() }) {
            if name.contains("claude") { return "claude" }
            if name.contains("codex") { return "codex" }
            if name == "pi" || name.hasPrefix("pi ") || name.hasPrefix("pi-") { return "pi" }
            if name.contains("antigravity") || name == "agy" || name.hasPrefix("agy ") || name.hasPrefix("agy-") { return "agy" }
            // Its installers name the program for the machine, 2.0's as agent-host: grok-macos-aarch64, agent-host-2.0.31-….
            if name == "grok" || name.hasPrefix("agent-host") || name.hasPrefix("grok ") || name.hasPrefix("grok-") || name.hasSuffix(" - grok") { return "grok" }
        }
        return "agent"
    }

    public static func conversationLabel(_ title: String?) -> String? {
        guard let title = title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty else { return nil }
        return title
    }

    /// Shell integration titles an idle prompt with its folder (`~/src/app`, `…/src/app`,
    /// bash's `\w`) and a running command with its command line.
    public static func titleNamesDirectory(_ title: String, _ directory: String) -> Bool {
        let title = title.trimmingCharacters(in: .whitespaces)
        guard let first = title.first, "~/…".contains(first) else { return false }
        if title == "~" || title == "/" { return true }
        return (title as NSString).lastPathComponent == (directory as NSString).lastPathComponent
    }
}
