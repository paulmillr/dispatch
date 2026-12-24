//! Pure shell startup preparation for the current protocol native executor.
use std::{ffi::OsString, path::{Path, PathBuf}, process::Command};

/// The Ghostty version the helper's terminal follows (Vendor/Term's `ghosttyVersion`).
const GHOSTTY: &str = "1.3.2-HEAD-+31bdcd5";
/// The shell integration features 0.1.9's terminal turns on (its TerminalRuntime's `shell-integration-features =
/// no-cursor,no-sudo,title,no-ssh-env,no-ssh-terminfo,no-path`): the title only.
const FEATURES: &str = "title";

/// The app bundle's Contents directory `executable` is in (`<name>.app/Contents/...`), if it is in one.
pub fn bundle(executable: &Path) -> Option<PathBuf> {
    let app = executable.ancestors().find(|a| a.file_name() == Some("Contents".as_ref()) && a.parent().and_then(Path::extension) == Some("app".as_ref()))?;
    Some(app.to_path_buf())
}

/// Where Ghostty's resources would be (its shell integration in them, its terminfo beside them): GHOSTTY_RESOURCES_DIR
/// as this helper inherited it, else the app bundle's `Contents/Resources/ghostty` when `executable` is in one.
pub fn resources(env: &dyn Fn(&str) -> Option<OsString>, executable: &Path) -> Option<PathBuf> {
    let inherited = env("GHOSTTY_RESOURCES_DIR").filter(|r| !r.is_empty()).map(PathBuf::from);
    inherited.or_else(|| bundle(executable).map(|c| c.join("Resources/ghostty")))
}

/// The directories of Ghostty's `resources` a `shell` uses: the resources, their terminfo and the shell's integration
/// (zsh: its ZDOTDIR; the others: the integration root).
fn layout(resources: &Path, shell: &str) -> [PathBuf; 3] {
    let integration = resources.join("shell-integration");
    [resources.into(), resources.with_file_name("terminfo"), if shell == "zsh" { integration.join("zsh") } else { integration }]
}

/// Ghostty's environment for a shell in the helper's terminal (Launch's Subprocess and shell integration): with its
/// resources (`dir`: those of `layout` that are directories), they and its terminfo (TERM xterm-ghostty when that is
/// there) and the shell's integration where the shell reads it (zsh: its ZDOTDIR, chaining to `zdotdir`, the one the
/// shell had otherwise; fish: XDG_DATA_DIRS; bash: the helper's rcfile sources it).
fn ghostty(command: &mut Command, shell: &str, resources: Option<&Path>, zdotdir: Option<OsString>, env: &dyn Fn(&str) -> Option<OsString>, dir: &dyn Fn(&Path) -> bool) {
    command.env("COLORTERM", "truecolor").env("TERM_PROGRAM", "ghostty").env("TERM_PROGRAM_VERSION", GHOSTTY);
    let Some([resources, terminfo, integration]) = resources.filter(|r| dir(r)).map(|r| layout(r, shell)) else { return };
    command.env("GHOSTTY_RESOURCES_DIR", &resources).env("GHOSTTY_SHELL_FEATURES", FEATURES).env("TERM", if dir(&terminfo) { "xterm-ghostty" } else { "xterm-256color" });
    if dir(&terminfo) {
        command.env("TERMINFO", terminfo);
    }
    match shell {
        "zsh" if dir(&integration) => {
            match zdotdir {
                Some(zdotdir) => command.env("GHOSTTY_ZSH_ZDOTDIR", zdotdir),
                None => command.env_remove("GHOSTTY_ZSH_ZDOTDIR"),
            };
            command.env("ZDOTDIR", integration);
        }
        "fish" if dir(&integration) => {
            data(command, &integration, env);
            command.env("GHOSTTY_SHELL_INTEGRATION_XDG_DIR", &integration);
        }
        _ => {}
    }
}

/// Prepend a vendor's data directory, keeping previously prepared and inherited vendors.
fn data(command: &mut Command, path: &Path, env: &dyn Fn(&str) -> Option<OsString>) {
    let previous = command.get_envs().find(|(k, _)| *k == "XDG_DATA_DIRS").and_then(|(_, v)| v.map(OsString::from))
        .or_else(|| env("XDG_DATA_DIRS")).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut value = path.as_os_str().to_os_string();
    if !previous.is_empty() { value.push(":"); value.push(previous); }
    command.env("XDG_DATA_DIRS", value);
}

/// Function definitions injected into interactive shells: POSIX (zsh/bash) and fish.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Integration {
    pub posix: String,
    pub fish: String,
    /// Its startup files last as long as the helper (`native`): every zsh started below them reads them, a
    /// non-interactive one too (a tmux server's `$SHELL -c` starting its command), as the old app's native files did.
    pub lasting: bool,
    pub wrappers: Vec<(String, String)>,
    /// Unconditional autoload files; the same bodies make `fish`'s guarded inline definitions.
    pub fish_functions: Vec<(String, String)>,
}

impl Integration {
    /// Typed harnesses run `dispatch-helper launch <key>`; ssh and mosh run the helper's CLI, inheriting the pane's
    /// environment. Keep the user's functions and aliases.
    pub fn typed(programs: &[(String, String)]) -> Self {
        let mut integration = Self::default();
        let programs = programs.iter().map(|(program, key)| (program.as_str(), format!("launch {key}"))).chain([("ssh", "ssh".to_string()), ("mosh", "mosh".to_string())]);
        for (program, arguments) in programs {
            integration.wrappers.push((program.into(), format!("#!/bin/sh\nexec \"$DISPATCH_SSH_HELPER\" {arguments} \"$@\"\n")));
            integration.posix.push_str(&format!(
                "if ! typeset -f {program} >/dev/null 2>&1 && ! alias {program} >/dev/null 2>&1; then\nfunction {program} {{ command \"$DISPATCH_SSH_HELPER\" {arguments} \"$@\"; }}\nfi\n"
            ));
            integration.fish_function(program, format!("function {program}; command $DISPATCH_SSH_HELPER {arguments} $argv; end"));
        }
        integration
    }

    /// A shell of the helper serving the app also starts the tmux servers it runs with these wrappers, as the old app's
    /// NativeSSHEnvironment tmux function did: their shells read the same startup files, so ssh typed in them goes
    /// through the helper too. The files live in the helper's run folder (`run`), as the old app's lived in its
    /// instance's: a server's shells started after the helper ended have none. Keep the user's function or alias.
    pub fn native(mut self) -> Self {
        self.lasting = true;
        // Bash panes on an existing server have no startup rcfile. Export only our guarded wrappers.
        let exported=self.wrappers.iter().map(|(name,_)|name.as_str()).collect::<Vec<_>>().join(" ");
        self.posix.push_str(&format!("[ -n \"${{BASH_VERSION-}}\" ] && export -f {exported} 2>/dev/null\n"));
        self.wrappers.push(("tmux".into(), "#!/bin/sh\nexec \"$DISPATCH_SSH_HELPER\" tmux \"$@\"\n".into()));
        self.posix.push_str(concat!(
            "if ! typeset -f tmux >/dev/null 2>&1 && ! alias tmux >/dev/null 2>&1; then\n",
            "function tmux { command env \"DISPATCH_SSH_ZDOTDIR=${DISPATCH_SSH_ZDOTDIR:-${ZDOTDIR:-$HOME}}\" \"ZDOTDIR=$DISPATCH_SSH_STARTUP\" ",
            "\"XDG_DATA_DIRS=$DISPATCH_SSH_STARTUP:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}\" \"$DISPATCH_SSH_HELPER\" tmux \"$@\"; }\nfi\n",
        ));
        self.fish_function("tmux", concat!(
            "function tmux; set -l user $HOME; set -q ZDOTDIR; and set user $ZDOTDIR; ",
            "set -q DISPATCH_SSH_ZDOTDIR; and set user $DISPATCH_SSH_ZDOTDIR; set -l data (string join : -- $XDG_DATA_DIRS); ",
            "test -n \"$data\"; or set data /usr/local/share:/usr/share; command env \"DISPATCH_SSH_ZDOTDIR=$user\" ",
            "\"ZDOTDIR=$DISPATCH_SSH_STARTUP\" \"XDG_DATA_DIRS=$DISPATCH_SSH_STARTUP:$data\" $DISPATCH_SSH_HELPER tmux $argv; end",
        ).into());
        self
    }

    fn fish_function(&mut self, name: &str, definition: String) {
        self.fish.push_str(&format!("if not functions -q {name}; {definition}; end\n"));
        self.fish_functions.push((name.into(), format!("{definition}\n")));
    }
}

/// The environment `command` starts with from the inherited `env`: what it sets, without what it removes, else `env`'s.
pub fn started<'a>(command: &'a Command, env: &'a dyn Fn(&str) -> Option<OsString>) -> impl Fn(&str) -> Option<OsString> + 'a {
    move |key| match command.get_envs().find(|(name, _)| *name == key) {
        Some((_, value)) => value.map(OsString::from),
        None => env(key),
    }
}

/// What a server a shell of this integration starts needs so that its own shells read the same startup files (ssh typed
/// in them goes through the helper too): the native integration's tmux function (`native`) in Rust, for the servers no
/// such function starts (herdr: the helper's, a typed launch's). That function's text cannot carry herdr: the
/// integration's text is part of every native/startup prepare record. Nothing without an integration.
pub fn reentry(env: &dyn Fn(&str) -> Option<OsString>, home: &Path) -> Vec<(String, String)> {
    let Some(startup) = env("DISPATCH_SSH_STARTUP") else { return Vec::new() };
    // `${X:-...}`: an empty value is no value.
    let set = |key: &str| env(key).filter(|value| !value.is_empty());
    // The user's ZDOTDIR as a started shell has it: its wrappers have run (`DISPATCH_SSH_ZDOTDIR=${ZDOTDIR:-$HOME}`), so
    // never the startup directory, whose .zshenv would source itself (an empty or startup value here is prepare's).
    let user = |key: &str| set(key).filter(|value| *value != startup);
    let user = user("DISPATCH_SSH_ZDOTDIR").or_else(|| user("ZDOTDIR")).or_else(|| env("HOME")).unwrap_or_else(|| home.as_os_str().into());
    let mut data = startup.clone();
    data.push(":");
    data.push(set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into()));
    let mut values=vec![("DISPATCH_SSH_HELPER", env("DISPATCH_SSH_HELPER")), ("DISPATCH_SSH_STARTUP", Some(startup.clone())), ("ZDOTDIR", Some(startup)),
        ("DISPATCH_SSH_ZDOTDIR", Some(user)), ("XDG_DATA_DIRS", Some(data)),
        (crate::hooks::ENDPOINT,env(crate::hooks::ENDPOINT)),(crate::hooks::CAPABILITY,env(crate::hooks::CAPABILITY))];
    let functions=crate::assemble::TYPED.iter().map(|(name,_)|*name).chain(["ssh","mosh"])
        .map(|name|format!("BASH_FUNC_{name}%%")).collect::<Vec<_>>();
    values.extend(functions.iter().map(|name|(name.as_str(),env(name))));
    values.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?.into_string().ok()?))).collect()
}

const BASHRC: &str = include_str!("bashrc");
const BASH_LAUNCH: &str = "if (( BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 2) )); then exec -a sh \"$SHELL\" --noprofile -il; else exec \"$SHELL\" --posix -il; fi";

/// The shell named by a Settings command, past `env`, its options and assignments (upstream shellExecutable).
/// Read words like Ghostty's Launch.words: double quotes group words, with backslashes before a quote escaped.
fn shell_executable(command: &str) -> Option<String> {
    let bytes = command.as_bytes().split(|byte| *byte == 0).next()?;
    let blank = |byte: u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
    let (mut words, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        while at < bytes.len() && blank(bytes[at]) { at += 1; }
        if at == bytes.len() { break; }
        let (mut word, mut slashes, mut quoted) = (Vec::new(), 0, false);
        while at < bytes.len() && (quoted || !blank(bytes[at])) {
            let byte = bytes[at];
            at += 1;
            if byte == b'\\' { slashes += 1; continue; }
            word.extend(std::iter::repeat_n(b'\\', if byte == b'"' { slashes / 2 } else { slashes }));
            if byte != b'"' || slashes % 2 == 1 { word.push(byte); } else { quoted = !quoted; }
            slashes = 0;
        }
        word.extend(std::iter::repeat_n(b'\\', slashes));
        words.push(String::from_utf8_lossy(&word).into_owned());
    }
    let assignment = |word: &str| word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c == '_' || c.is_alphabetic())
            && name.chars().all(|c| c == '_' || c.is_alphabetic() || c.is_numeric())
    });
    let mut words = words.into_iter().peekable();
    while words.peek().is_some_and(|word| assignment(word)) { words.next(); }
    if words.peek().is_some_and(|word| Path::new(word).file_name() == Some("env".as_ref())) {
        words.next();
        while words.peek().is_some_and(|word| word.starts_with('-') || assignment(word)) {
            let option = words.next()?;
            if ["-u", "-C", "-P", "-S", "--unset", "--chdir"].contains(&option.as_str()) { words.next(); }
        }
    }
    let executable = words.next()?;
    let name = Path::new(&executable).file_name()?.to_str()?;
    ["ash", "bash", "csh", "dash", "elvish", "fish", "ksh", "mksh", "nu", "oksh", "pwsh", "sh", "tcsh", "xonsh", "yash", "zsh"]
        .contains(&name).then_some(executable)
}

/// The shell command plus the startup files it needs (name, bytes) in `path`. `env` reads the
/// helper's own environment (ZDOTDIR, ENV, HISTFILE, HOME), like the old code's std::env; `dir` whether a path is a
/// directory (Ghostty's `resources`, see `layout`).
pub fn prepare(
    shell: &Path,
    home: &Path,
    path: &Path,
    helper: &Path,
    original: Option<&str>,
    integration: Option<&Integration>,
    resources: Option<&Path>,
    env: &dyn Fn(&str) -> Option<OsString>,
    dir: &dyn Fn(&Path) -> bool,
) -> (Command, Vec<(String, Vec<u8>)>) {
    let name = shell.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let named = original.and_then(shell_executable);
    let mut files = Vec::new();
    let mut command = Command::new(shell);
    command
        .env("SHELL", named.as_deref().map(Path::new).unwrap_or(shell))
        .env("TERM", "xterm-256color")
        .env_remove("DISPATCH_SSH_TOKEN")
        .env_remove("DISPATCH_SSH_SOCKET");
    let Some(integration) = integration else {
        ghostty(&mut command, name, resources, env("ZDOTDIR"), env, dir);
        if let Some(original) = original {
            command.arg("-c").arg(original);
        } else {
            command.arg("-l");
        }
        return (command, files);
    };
    // The startup directory's wrappers come after Ghostty's (zsh: its ZDOTDIR chains to theirs).
    ghostty(&mut command, name, resources, Some(path.as_os_str().into()), env, dir);
    command
        .env("DISPATCH_SSH_HELPER", helper)
        .env("DISPATCH_SSH_STARTUP", path);
    let (posix, lasting) = (integration.posix.as_str(), integration.lasting);
    let ghostly = command.get_envs().any(|(k, v)| k == "ZDOTDIR" && v.is_some());
    match Some(name) {
        Some("zsh") => {
            command.env(
                "DISPATCH_SSH_ZDOTDIR",
                env("DISPATCH_SSH_ZDOTDIR").or_else(|| env("GHOSTTY_ZSH_ZDOTDIR")).or_else(|| env("ZDOTDIR")).or_else(|| env("HOME")).unwrap_or_else(|| home.as_os_str().into()),
            );
            for name in [".zshenv", ".zprofile", ".zshrc", ".zlogin", ".zlogout"] {
                let history = if name == ".zshrc" {
                    "[[ ${HISTFILE-} == $DISPATCH_SSH_STARTUP/.zsh_history ]] && HISTFILE=$ZDOTDIR/.zsh_history\n"
                } else {
                    ""
                };
                let integration = if name == ".zshrc" || name == ".zlogin" {
                    posix
                } else {
                    ""
                };
                // Redirect only while another startup wrapper is needed. A persistent tmux
                // server must inherit the user's ZDOTDIR, not a private directory removed when
                // this shell exits. Leaving the user directory also lets zsh load .zlogout.
                let next = match name {
                    ".zshenv" if lasting => "ZDOTDIR=$DISPATCH_SSH_STARTUP\n",
                    ".zshenv" => {
                        "if [[ -o interactive || -o login ]]; then ZDOTDIR=$DISPATCH_SSH_STARTUP; fi\n"
                    }
                    ".zprofile" => "ZDOTDIR=$DISPATCH_SSH_STARTUP\n",
                    ".zshrc" => "if [[ -o login ]]; then ZDOTDIR=$DISPATCH_SSH_STARTUP; fi\n",
                    _ => "",
                };
                // A source alias or SH_WORD_SPLIT with a space in the folder must not skip the user's file.
                let script = format!(
                    "ZDOTDIR=$DISPATCH_SSH_ZDOTDIR\n{history}[[ -r $ZDOTDIR/{name} ]] && builtin source \"$ZDOTDIR/{name}\"\nDISPATCH_SSH_ZDOTDIR=${{ZDOTDIR:-$HOME}}\n{next}{integration}"
                );
                files.push((name.into(), script.into_bytes()));
            }
            // Ghostty's ZDOTDIR, when it is there, hands over to this one (GHOSTTY_ZSH_ZDOTDIR).
            if !ghostly {
                command.env("ZDOTDIR", path);
            }
            if let Some(original) = original {
                command.arg("-c").arg(format!("{posix}{original}"));
            } else {
                command.arg("-l");
            }
        }
        Some("bash") => {
            if let Some(original) = original {
                command.arg("-c").arg(format!("{posix}{original}"));
            } else {
                files.push((
                    "bashrc".into(),
                    BASHRC.replace("# DISPATCH_INTEGRATION", posix).into_bytes(),
                ));
                if let Some(original) = env("ENV") {
                    command
                        .env("DISPATCH_SSH_BASH_ENV", original)
                        .env("DISPATCH_SSH_BASH_ENV_SET", "1");
                } else {
                    command
                        .env_remove("DISPATCH_SSH_BASH_ENV")
                        .env_remove("DISPATCH_SSH_BASH_ENV_SET");
                }
                command.env("ENV", path.join("bashrc"));
                if env("HISTFILE").is_none() {
                    let home = env("HOME")
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(|| home.into());
                    command
                        .env("HISTFILE", home.join(".bash_history"))
                        .env("DISPATCH_SSH_BASH_HISTORY", "1");
                }
                // Old Bash reads ENV when invoked as sh, then enters POSIX mode after its startup file (the rcfile's
                // first-prompt hook restores normal mode). New Bash reads ENV with --posix. Both exec in the same PTY.
                command.args(["--noprofile", "--norc", "-p", "-c", BASH_LAUNCH]);
            }
        }
        Some("fish") => {
            if original.is_none() {
                command.arg("-l");
                data(&mut command, path, env);
                files.extend(integration.fish_functions.iter().map(|(name, definition)| (format!("fish/vendor_functions.d/{name}.fish"), definition.as_bytes().to_vec())));
            } else {
                command.args(["-C", &integration.fish]);
            }
            if let Some(original) = original {
                command.arg("-c").arg(original);
            }
        }
        _ => {
            if let Some(original) = original {
                command.arg("-c").arg(original);
            } else {
                command.arg("-l");
            }
        }
    }
    (command, files)
}

/// `shell` as a Mac's local terminal starts it: after login(1) (`login`: /usr/bin/login), which 0.1.9 ran beside the
/// shell, not around it (its renderer's own terminal ran Ghostty's Exec, Vendor/Term Launch.exec, around its client; the
/// helper started the shell itself). login prints the "Last login" line unless ~/.hushlogin is there (`-q`) and ends;
/// the shell then takes the started process over, with its own arguments and environment. Never login's child: login is
/// root's, which the helper may not inspect (process::snapshot), so an idle shell under it read as busy and a tmux
/// control client typed in it could not be verified. The account's name is read when it starts (`id -un`), so that
/// starting it asks the helper nothing it would have to record. A test's helper never runs it (native.rs `logs_in`): its
/// terminals start the same login shell without touching the account's login records.
pub fn login(shell: Command, login: &Path) -> Command {
    const SCRIPT: &str = r#"login=$1; shift; "$login" $([ -e "$HOME/.hushlogin" ] && echo -q) -flp "$(/usr/bin/id -un)" /usr/bin/true; exec "$@""#;
    let mut command = Command::new("/bin/sh");
    command.args(["-c", SCRIPT, "sh"]).arg(login).arg(shell.get_program()).args(shell.get_args());
    for (key, value) in shell.get_envs() {
        match value { Some(value) => command.env(key, value), None => command.env_remove(key) };
    }
    if let Some(directory) = shell.get_current_dir() { command.current_dir(directory); }
    command
}
