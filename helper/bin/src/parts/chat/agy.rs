//! Google Antigravity CLI, driven through its interactive terminal.
pub(super) mod discovery;
pub(super) mod screen;
pub(super) mod transcript;

/// agy 1.5.23's slash commands, for composer completion.
pub(super) const COMMANDS: &[&str] = &[
    "/add-dir",
    "/agents",
    "/artifact",
    "/browser",
    "/btw",
    "/changelog",
    "/codesearch",
    "/compact",
    "/config",
    "/context",
    "/copy",
    "/diff",
    "/effort",
    "/exit",
    "/fork",
    "/goal",
    "/help",
    "/hooks",
    "/keybindings",
    "/learn",
    "/logout",
    "/mcp",
    "/model",
    "/permissions",
    "/plan",
    "/plugin",
    "/projects",
    "/rename",
    "/resume",
    "/rewind",
    "/schedule",
    "/skills",
    "/tasks",
    "/thinking",
    "/title",
];
