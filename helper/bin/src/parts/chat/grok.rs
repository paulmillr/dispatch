//! Grok Build (`grok`), driven through its interactive terminal. Observed with 1.0.122 and, of the 2.0 line (the unified build,
//! the same terminal over Cursor's agent), 2.0.31.
pub(super) mod discovery;
pub(super) mod limits;
pub(super) mod screen;
pub(super) mod store;
mod tools;
pub(super) mod transcript;
pub(super) mod unified;

/// Whether a program's name is Grok's. Its installer links `grok` to `~/.grok/downloads/grok-<system>-<processor>`, which
/// is the name its process has (cut to 15 or 16 characters by the system); 2.0's to `agent-host-<version>-<system>-…`.
pub(crate) fn named(name: &str) -> bool {
    ["grok", "agent-host"].contains(&name) || ["grok-macos-", "grok-linux-", "agent-host-"].iter().any(|prefix| name.starts_with(prefix))
}

/// One conversation a Grok process has open (`discovery`). One process can have several: `/new`, `/fork` and `/resume` keep
/// the earlier ones, and only the screen says which is shown (`screen::shown`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Conversation {
    pub session: String,
    pub transcript: std::path::PathBuf,
    /// Grok's own name for it: made after the first message, or given with `/rename`.
    pub title: Option<String>,
    /// The newest message typed into it, read only when its process has several open.
    pub prompt: Option<String>,
}

/// A message as Grok takes it for one: text that begins with '/' is a command to it, in several lines too, so it goes in a
/// fence, as Claude's does. Pasted, a '!' is no shell command.
pub(super) fn literal(text: &str) -> String {
    if text.trim_start().starts_with('/') { super::backend::fence(text) } else { text.to_owned() }
}

/// Grok's slash commands (1.0.122), for composer completion. `/exit`, `/home` and `/delete` leave the conversation.
pub(super) const COMMANDS: &[&str] = &[
    "/always-approve",
    "/auto",
    "/btw",
    "/compact",
    "/config-agents",
    "/context",
    "/context-window",
    "/copy",
    "/dashboard",
    "/deep-research",
    "/docs",
    "/doctor",
    "/effort",
    "/exit",
    "/export",
    "/feedback",
    "/fork",
    "/goal",
    "/hooks",
    "/imagine",
    "/loop",
    "/mcps",
    "/memory",
    "/model",
    "/new",
    "/personas",
    "/plan",
    "/plugins",
    "/privacy",
    "/release-notes",
    "/remember",
    "/rename",
    "/resume",
    "/rewind",
    "/session-info",
    "/settings",
    "/skills",
    "/theme",
    "/usage",
    "/view-plan",
    "/workflow",
];

#[test]
fn an_installed_grok_is_recognized_by_the_file_its_link_leads_to() {
    for name in ["grok", "grok-macos-aarch64", "grok-macos-aarch", "grok-linux-x86_6", "agent-host", "agent-host-2.0.3", "agent-host-2.0."] {
        assert!(named(name), "{name}");
    }
    for name in ["agent", "grok-cli", "grokking", "ngrok", ""] {
        assert!(!named(name), "{name}");
    }
}

#[test]
fn only_text_that_grok_would_run_is_fenced() {
    for text in ["hello", "!ls is a command", "see /tmp/notes", "# a heading"] {
        assert_eq!(literal(text), text);
    }
    for text in ["/model x\nsecond line", "  /new"] {
        assert!(literal(text).starts_with("```\n"), "{text}");
    }
}
