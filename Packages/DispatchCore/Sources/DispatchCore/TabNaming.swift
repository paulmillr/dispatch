import Foundation

/// Shared automatic tab-naming rules used by both the Mac (`TerminalTab` / `ContainerTab`) and iOS (`MobileTab` / `ChatConversations`).
public enum TabNaming {
    /// What a multiplexer names an agent Dispatch's typed launcher started (`claude` in a Dispatch shell on an SSH
    /// host runs `dispatch-helper launch claude`; tmux's automatic rename, and the helper's own terminals by its
    /// path, name it after that program): it says nothing about the tab. The Mac and the phone show the agent's.
    public static let launcher = "dispatch-helper"

    /// A name as shown: the agent's in place of the launcher's, and Antigravity's title ("⚑ 1 needs you · Antigravity
    /// CLI · Harbour plans") as the conversation it names.
    public static func shown(_ name: String, agent: String?) -> String {
        if let title = name.range(of: "Antigravity CLI · ") {
            let conversation = name[title.upperBound...].trimmingCharacters(in: .whitespaces)
            if !conversation.isEmpty { return conversation }
        }
        guard let agent, isLauncher(name) else { return name }
        return agent
    }

    /// Whether a name is the launcher's (its path's last part, as a helper terminal's title has it).
    public static func isLauncher(_ name: String) -> Bool {
        (name.trimmingCharacters(in: .whitespaces) as NSString).lastPathComponent == launcher
    }

    /// Whether a window's name is the user's: renamed, but not to its agent's own name (`agent`), which a launch from
    /// the phone gives its new window (`launch.names`: tmux's `new-window -n claude`, herdr's `tab.rename`) and which
    /// tmux and herdr report as a rename like any other. Such a tab still follows its conversation's title.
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
    /// pi or agy (Antigravity), else "agent". The topology says an agent runs, not which; Chat's binding names it exactly.
    public static func agent(named names: [String?]) -> String {
        for name in names.compactMap({ $0?.lowercased() }) {
            if name.contains("claude") { return "claude" }
            if name.contains("codex") { return "codex" }
            if name == "pi" || name.hasPrefix("pi ") || name.hasPrefix("pi-") { return "pi" }
            if name.contains("antigravity") || name == "agy" || name.hasPrefix("agy ") || name.hasPrefix("agy-") { return "agy" }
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
