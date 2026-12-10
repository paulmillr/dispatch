/// Long enough for `status` on a large tree on a slow disk; the process group is killed after it.
const DEADLINE: Duration = Duration::from_secs(20);
/// Output bytes when the request names no bound, and the most any request gets.
const DEFAULT: u64 = 2 << 20;
const CAP: u64 = 8 << 20;
/// stderr kept for a failure's message; git's own errors are a few lines.
const ERRORS: usize = 64 << 10;
/// The most commits one `log` may ask for: the app pages 200 at a time.


/// Before the subcommand, for every run. Repository and user configuration can name programs git runs while
/// reading (an fsmonitor hook, an external diff, gpg) or change the output the app parses; these win over it.
const GLOBAL: [&str; 41] = [
    "--no-pager",
    "-c",
    "core.quotepath=false",
    "-c",
    "color.ui=never",
    "-c",
    "color.diff=never",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "diff.external=",
    // The patch shape the app parses: `a/` and `b/` prefixes, paths from the top, submodules as one line.
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "diff.srcPrefix=a/",
    "-c",
    "diff.dstPrefix=b/",
    "-c",
    "diff.relative=false",
    "-c",
    "diff.submodule=short",
    // `diff` refreshes the index's stat data on disk after comparing the work tree, whatever
    // GIT_OPTIONAL_LOCKS says (only `status` honours that); without the refresh its output is the same.
    "-c",
    "diff.autoRefreshIndex=false",
    // Signature checks run gpg or ssh-keygen, which write their own state.
    "-c",
    "log.showSignature=false",
    // `%D` names refs as the app reads them (`HEAD -> main, tag: v1`), not `refs/heads/main`.
    "-c",
    "log.decorate=short",
    // A `log` or `show` without a format uses `format.pretty`, which may hold `%G?` (a signature check).
    "-c",
    "format.pretty=medium",
    // Whatever still asks for a signature check finds no program to run.
    "-c",
    "gpg.program=/nonexistent",
    "-c",
    "gpg.openpgp.program=/nonexistent",
    "-c",
    "gpg.x509.program=/nonexistent",
    "-c",
    "gpg.ssh.program=/nonexistent",
    // A partial clone fetches missing objects on demand: no network, no new objects.
    "-c",
    "protocol.allow=never",
];

/// After `diff`, `log` and `show`: an empty `diff.external` alone makes git try to run "", and attribute diff
/// drivers (`diff.<driver>.command`, `textconv`) are programs the repository names.
const DIFFS: [&str; 2] = ["--no-ext-diff", "--no-textconv"];

/// After `status` and `diff`: looking inside a submodule's checkout runs git there, with that submodule's own
/// configuration (`.git/modules/<name>/config`), whose filters the helper does not read. A submodule is compared
/// by its commit alone. The option, not `diff.ignoreSubmodules`: `submodule.<name>.ignore` (even in the tracked
/// `.gitmodules`) wins over the configuration, never over the command line.
const SUBMODULES: &str = "--ignore-submodules=dirty";

/// What a run takes from the helper process. Tests give their own environment and deadline: the process
/// environment is shared by tests running in parallel, and a 20 s wait is too long for one.
#[derive(Clone)]
struct Settings {
    /// None: the helper's own (a replay restores the recorded one before anything runs).
    pub environment: Option<Vec<(OsString, OsString)>>,
    pub deadline: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            environment: None,
            deadline: DEADLINE,
        }
    }
}

fn kept(name: &OsString) -> bool {
    matches!(
        name.as_encoded_bytes(),
        b"PATH" | b"HOME" | b"USER" | b"GIT_CONFIG_NOSYSTEM" | b"GNUPGHOME"
    )
}

/// The run's environment: the request's, else the helper's own (a replay restores the recorded one before anything
/// runs), and the directories of its PATH (none: /usr/bin:/bin).
fn environment(settings: &Settings) -> (Vec<(OsString, OsString)>, Vec<PathBuf>) {
    let environment = settings.environment.clone().unwrap_or_else(|| std::env::vars_os().collect());
    let path = environment.iter().find(|(name, _)| name.as_encoded_bytes() == b"PATH").map(|(_, value)| value.clone());
    let directories = std::env::split_paths(&path.unwrap_or_else(|| OsString::from("/usr/bin:/bin"))).collect();
    (environment, directories)
}

/// Where a signature check's programs are looked for after the helper's PATH: Homebrew's, GPG Suite's and the
/// system's.
const SIGNING: [&str; 5] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/local/MacGPG2/bin", "/usr/bin", "/bin"];

/// What `verify-commit` runs, set after GLOBAL (which points every signing program nowhere), so the repository's own
/// configuration names none of it: gpg and ssh-keygen as `trusted` `found` them, never X.509's gpgsm, and the SSH
/// signers the user allows (their own configuration's `gpg.ssh.allowedSignersFile`, else none): a repository naming
/// its own file would vouch for its own key.
fn signing(found: &BTreeMap<String, PathBuf>, signers: Option<&str>, wrapper: Option<&Path>) -> (Vec<String>, Option<PathBuf>) {
    // The caller observed that the helper image still exists; a deleted/replaced image cannot wrap gpg.
    let gpg = found.get("gpg").zip(wrapper.filter(|path| path.is_absolute()));
    let program = gpg.map_or_else(|| "/nonexistent".to_owned(), |(_, path)| path.display().to_string());
    let verifier = gpg.map(|(path, _)| path.clone());
    let found = |name: &str| found.get(name).map_or_else(|| "/nonexistent".to_owned(), |path| path.display().to_string());
    let arguments = [
        format!("gpg.program={program}"),
        format!("gpg.openpgp.program={program}"),
        format!("gpg.ssh.program={}", found("ssh-keygen")),
        "gpg.x509.program=/nonexistent".to_owned(),
        format!("gpg.ssh.allowedSignersFile={}", signers.unwrap_or("/dev/null")),
        // A repository could otherwise lower the trust a good signature needs.
        "gpg.minTrustLevel=undefined".to_owned(),
    ]
    .into_iter()
    .flat_map(|value| ["-c".to_owned(), value])
    .collect();
    (arguments, verifier)
}

/// `git -C <path>` (`program`, as `programs` found it), its environment and GLOBAL, then each filter of the repository
/// turned off, then `args`.
fn command(settings: &Settings, program: &Path, path: &Path, filters: &[String], extra: &[String], args: &[&str]) -> Command {
    let (environment, _) = environment(settings);
    let mut child_directories: Vec<&Path> = program.parent().into_iter().collect();
    for directory in [Path::new("/usr/bin"), Path::new("/bin")] {
        if !child_directories.contains(&directory) { child_directories.push(directory); }
    }
    let child_path = std::env::join_paths(child_directories).unwrap_or_else(|_| OsString::from("/usr/bin:/bin"));
    let mut command = Command::new(program);
    command.env_clear();
    for (name, value) in environment.into_iter().filter(|(name, _)| kept(name)) {
        if name.as_encoded_bytes() == b"PATH" {
            // An empty or relative PATH component means the helper's current directory. A read request must
            // never turn a repository-local `git` executable into code execution.
            command.env(name, &child_path);
        } else if name.as_encoded_bytes() != b"HOME" || Path::new(&value).is_absolute() {
            command.env(name, value);
        }
    }
    // The app matches git's own words (`not a git repository`) and its English dates; a translated git breaks
    // that. File names are unaffected: core.quotepath=false prints them as their bytes in any locale.
    command.env("LC_ALL", "C");
    // Status and diff refresh the index's stat data when they can lock it: a write, and a lock a user's own
    // git would trip over.
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.env("GIT_PAGER", "cat");
    command.env("GIT_NO_LAZY_FETCH", "1");
    // On Git < 2.45 (where GIT_NO_LAZY_FETCH is ignored), GIT_ALLOW_PROTOCOL="" overrides repo-local protocol.<name>.allow.
    command.env("GIT_ALLOW_PROTOCOL", "");
    // User and system configuration are not needed to read repository state and add independent executable
    // configuration sources. Repository-local configuration is inspected afresh immediately below.
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    command.env("GIT_CONFIG_SYSTEM", "/dev/null");
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command.arg("-C").arg(path).args(GLOBAL);
    for name in filters {
        // Empty commands are no commands (git skips them), and a filter that is not required may then do
        // nothing, so the file is compared as it is on disk.
        for key in ["clean=", "process=", "required=false"] {
            command.arg("-c").arg(format!("filter.{name}.{key}"));
        }
    }
    command.args(extra);
    command.arg(args[0]);
    if matches!(args[0], "diff" | "log" | "show") {
        command.args(DIFFS);
    }
    if matches!(args[0], "status" | "diff") {
        command.arg(SUBMODULES);
    }
    command.args(&args[1..]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn git_command_disables_all_protocols() {
        let cmd = command(&crate::parts::git::native::Settings::default(), Path::new("/usr/bin/git"), Path::new("."), &[], &[], &["status"]);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.iter().any(|(k, v)| *k == "GIT_ALLOW_PROTOCOL" && *v == Some(OsStr::new(""))));
        assert!(envs.iter().any(|(k, v)| *k == "GIT_NO_LAZY_FETCH" && *v == Some(OsStr::new("1"))));
    }
}
