/// The original `codex` arguments: which belong to the private server and whether a picker needs
/// the launch directory; upstream CodexLauncher.swift:10-62.
#[derive(Default)]
pub struct Invocation {
    pub server: Vec<String>,
    directory: bool,
    selects: bool,
    all: bool,
}

impl Invocation {
    /// None keeps the CLI's own semantics (subcommands, help, profiles, unknown flags).
    pub fn parse(arguments: &[String]) -> Option<Self> {
        const VALUES: [&str; 12] = [
            "-m",
            "--model",
            "-s",
            "--sandbox",
            "-a",
            "--ask-for-approval",
            "-C",
            "--cd",
            "--add-dir",
            "--local-provider",
            "-i",
            "--image",
        ];
        const FLAGS: [&str; 8] = [
            "--no-alt-screen",
            "--oss",
            "--search",
            "--full-auto",
            "--approve-for-me",
            "--dangerously-bypass-approvals-and-sandbox",
            "--last",
            "--all",
        ];
        let mut result = Self::default();
        let mut positional = false;
        let mut index = 0;
        for _ in 0..=arguments.len() {
            let Some(argument) = arguments.get(index).map(String::as_str) else {
                break;
            };
            if ["-c", "--config", "--enable", "--disable"].contains(&argument) {
                result
                    .server
                    .extend([argument.to_owned(), arguments.get(index + 1)?.clone()]);
                index += 2;
                continue;
            }
            if ["--config=", "--enable=", "--disable="]
                .iter()
                .any(|prefix| argument.starts_with(prefix))
            {
                result.server.push(argument.into());
                index += 1;
                continue;
            }
            if VALUES.contains(&argument) {
                arguments.get(index + 1)?;
                result.directory |= argument == "-C" || argument == "--cd";
                index += 2;
                continue;
            }
            result.directory |= argument.starts_with("--cd=");
            result.all |= argument == "--all";
            if VALUES
                .iter()
                .filter(|value| value.starts_with("--"))
                .any(|value| {
                    argument
                        .strip_prefix(value)
                        .is_some_and(|rest| rest.starts_with('='))
                })
                || FLAGS.contains(&argument)
            {
                index += 1;
                continue;
            }
            if argument == "--" {
                if index + 1 < arguments.len() {
                    result.selects = false;
                }
                return Some(result);
            }
            if argument.starts_with('-') {
                return None;
            }
            if positional {
                result.selects = false;
            } else {
                if SUBCOMMANDS.contains(&argument) {
                    return None;
                }
                result.selects = argument == "resume" || argument == "fork";
                positional = true;
            }
            index += 1;
        }
        Some(result)
    }

    /// A remote TUI has no implicit cwd: a resume/fork picker gets the launch directory unless an
    /// explicit id, --all or a directory override is given; upstream CodexLauncher.swift:16-22.
    pub fn remote(&self, arguments: &[String], endpoint: &str, directory: &str) -> Vec<String> {
        let mut result = vec!["--remote".to_owned(), endpoint.into()];
        if self.selects && !self.all && !self.directory {
            result.extend(["--cd".to_owned(), directory.into()]);
        }
        result.extend(arguments.iter().cloned());
        result
    }
}

const SUBCOMMANDS: [&str; 28] = [
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "mcp-server",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "apply",
    "a",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "unarchive",
    "cloud",
    "exec-server",
    "features",
    "help",
];

/// Whether to isolate a TUI fallback. Explicit endpoints and service commands keep their own
/// launch policy. Unknown options must not silently opt an interactive launch into the shared
/// daemon; after one, positional arguments may be option values, so stop classifying commands.
pub fn native(arguments: &[String]) -> bool {
    let mut arguments = arguments.iter();
    let mut positional = false;
    for _ in 0..=arguments.len() {
        let Some(argument) = arguments.next() else {
            break;
        };
        let (option, inline) = argument
            .split_once('=')
            .map_or((argument.as_str(), false), |(key, _)| (key, true));
        match option {
            "--" => return true,
            "--remote" | "--no-daemon" | "--help" | "-h" | "--version" | "-V" => return false,
            "-c" | "--config" | "--enable" | "--disable" | "-m" | "--model" | "-s"
            | "--sandbox" | "-a" | "--ask-for-approval" | "-C" | "--cd" | "--add-dir"
            | "--local-provider" | "-i" | "--image" | "-p" | "--profile" => {
                if !inline && arguments.next().is_none() {
                    return false;
                }
            }
            "--no-alt-screen"
            | "--strict-config"
            | "--worktree"
            | "--dangerously-bypass-hook-trust"
            | "--oss"
            | "--search"
            | "--full-auto"
            | "--approve-for-me"
            | "--dangerously-bypass-approvals-and-sandbox"
            | "--last"
            | "--all" => {}
            _ if argument.starts_with('-') => positional = true,
            _ if !positional => {
                if SUBCOMMANDS.contains(&argument.as_str()) {
                    return false;
                }
                positional = true;
            }
            _ => {}
        }
    }
    true
}

/// Said where a TUI with a profile falls back from the private server (docs/integrations.md).
pub const PROFILE: &str = "dispatch: codex --profile runs without Dispatch's private app server, so Chat works with this session through the terminal only (no native queue or live diffs) and /btw and /side are unavailable. To keep them, give the profile's settings as -c key=value options instead.";

/// The TUI arguments name a configuration profile (`-p`, `--profile`).
pub(super) fn profiled(arguments: &[String]) -> bool {
    let argv: Vec<String> = std::iter::once(String::from("codex"))
        .chain(arguments.iter().cloned())
        .collect();
    crate::parts::chat::codex::side::overrides(&argv).profile
}
