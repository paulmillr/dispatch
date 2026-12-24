use super::*;

/// A source alias or SH_WORD_SPLIT with a space in the folder must not skip the user's startup file.
#[test]
fn zsh_wrappers_source_the_users_files_with_the_builtin_and_a_quoted_path() {
    let env = |_: &str| None;
    let (_, files) = prepare(
        Path::new("/bin/zsh"),
        Path::new("/home/sam example"),
        Path::new("/run/startup-1"),
        Path::new("/h"),
        None,
        Some(&Integration::typed(&[])),
        None,
        &env,
        &|_| false,
    );
    for (name, bytes) in &files {
        let script = String::from_utf8(bytes.clone()).unwrap();
        let line = format!("[[ -r $ZDOTDIR/{name} ]] && builtin source \"$ZDOTDIR/{name}\"\n");
        assert!(script.contains(&line), "{name}: {script}");
        assert!(!script.contains(&format!("&& source $ZDOTDIR/{name}")), "{name}");
    }
}

/// A directory of the test's own (removed when dropped).
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!("dispatch-helper-startup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// S1 from shell-config-audit: a real interactive login loads the profile once, preserves its history/functions and
/// prompt command, and leaves POSIX mode off. On macOS /bin/bash exercises the upstream pre-4.2 first-prompt fix.
#[test]
fn bash_startup_keeps_the_profile_and_returns_to_normal_mode_before_input() {
    use std::io::Write;
    use std::process::Stdio;
    let root = Scratch::new("bash-normal-mode");
    let (home, startup) = (root.0.join("home"), root.0.join("startup"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&startup).unwrap();
    for (setup, prompt) in [("", ""), ("PROMPT_COMMAND='printf USER_PROMPT >&2'\n", "printf USER_PROMPT >&2")] {
        std::fs::write(home.join(".bash_profile"), format!("{setup}printf 'PROFILE\\n'\nHISTFILE=$HOME/.audit_history\nfunction profiled {{ printf PROFILED; }}\n")).unwrap();
        let env = |key: &str| (key == "HOME").then(|| home.as_os_str().to_owned());
        let (mut command, files) = prepare(Path::new("/bin/bash"), &home, &startup, Path::new("/helper"), None,
            Some(&Integration::typed(&[])), None, &env, &|_| false);
        for (name, bytes) in files { std::fs::write(startup.join(name), bytes).unwrap(); }
        // Reapply prepared values after clearing the process environment, keeping the account's files out of the test.
        let variables = command.get_envs().map(|(key, value)| (key.to_owned(), value.map(|value| value.to_owned()))).collect::<Vec<_>>();
        command.env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").env("PS1", "").env("PS2", "")
            .env("BASH_SILENCE_DEPRECATION_WARNING", "1").env("BASH_FUNC_exported%%", "() { printf EXPORTED; }");
        for (key, value) in variables { if let Some(value) = value { command.env(key, value); } }
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"printf 'READY\\n'; shopt -qo posix && printf 'POSIX\\n'; printf 'HIST=%s\\n' \"$HISTFILE\"; profiled; exported; printf '\\nPROMPT=%s\\n' \"${PROMPT_COMMAND-}\"; exit 0\n").unwrap();
        let output = child.wait_with_output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(text.matches("PROFILE\n").count(), 1, "{text}");
        assert!(!text.lines().any(|line| line == "POSIX"), "{text}");
        for expected in ["READY\n".to_owned(), format!("HIST={}\n", home.join(".audit_history").display()), "PROFILEDEXPORTED\n".into(), format!("PROMPT={prompt}\n")] {
            assert!(text.contains(&expected), "{expected}: {text}");
        }
    }
}

/// Upstream testSettingsShellCommandNamesItsShell, through the current owner's command environment.
#[test]
fn settings_shell_command_names_its_shell() {
    for (original, expected) in [
        (r#""/opt/some directory/bash" -il"#, "/opt/some directory/bash"),
        ("env FOO=1 -u BAR /opt/example/bin/zsh -l", "/opt/example/bin/zsh"),
        ("LANG=C fish", "fish"),
        ("htop", "/login/zsh"),
        ("env", "/login/zsh"),
        ("", "/login/zsh"),
        ("   ", "/login/zsh"),
        ("A=1 /usr/bin/env -i -C /work -P /bin --unset OLD --chdir /home -S flags FOO=1 /bin/sh -l", "/bin/sh"),
        ("env --unset=OLD --chdir=/work dash", "dash"),
        ("env -- /bin/bash", "/bin/bash"),
        (r#""/opt/quote\" directory/bash" -l"#, "/opt/quote\" directory/bash"),
        ("env -u", "/login/zsh"),
        ("1BAD=value fish", "/login/zsh"),
        ("/usr/bin/env FOO=1 htop", "/login/zsh"),
    ] {
        for integration in [None, Some(Integration::typed(&[]).native())] {
            let (command, _) = prepare(Path::new("/login/zsh"), Path::new("/h"), Path::new("/r"), Path::new("/helper"),
                Some(original), integration.as_ref(), None, &|_| None, &|_| false);
            assert_eq!(command.get_envs().find(|(key, _)| *key == "SHELL").unwrap().1,
                Some(std::ffi::OsStr::new(expected)), "{original}");
            assert_eq!(command.get_program(), "/login/zsh");
        }
    }
}

/// Programs started by the chosen shell inherit its identity rather than the account's login shell.
#[test]
fn settings_shell_command_children_inherit_its_shell() {
    let (mut command, _) = prepare(Path::new("/bin/bash"), Path::new("/h"), Path::new("/r"), Path::new("/helper"),
        Some("/bin/sh -c 'printf \"%s\" \"$SHELL\"'"), None, None, &|_| None, &|_| false);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, b"/bin/sh");
}

/// Fish reads these only at first use, after config.fish has set its own functions and search path.
#[test]
fn fish_wrappers_are_autoload_files() {
    let (_, files) = prepare(Path::new("/usr/bin/fish"), Path::new("/h"), Path::new("/r"), Path::new("/helper"), None,
        Some(&Integration::typed(&[("codex".into(), "codex".into())]).native()), None, &|_| None, &|_| false);
    let names = files.iter().map(|(name, _)| name.as_str()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names, ["fish/vendor_functions.d/codex.fish", "fish/vendor_functions.d/mosh.fish", "fish/vendor_functions.d/ssh.fish", "fish/vendor_functions.d/tmux.fish"].into());
    let ssh = String::from_utf8(files.iter().find(|(name, _)| name.ends_with("/ssh.fish")).unwrap().1.clone()).unwrap();
    assert!(ssh.starts_with("function ssh;"));
    assert!(ssh.contains("command $DISPATCH_SSH_HELPER ssh $argv"));
    let tmux = String::from_utf8(files.iter().find(|(name, _)| name.ends_with("/tmux.fish")).unwrap().1.clone()).unwrap();
    assert!(tmux.contains("string join : -- $XDG_DATA_DIRS"));
}

/// A user function, including one autoloaded from a path config.fish adds, takes precedence over the wrapper.
#[test]
fn fish_wrappers_keep_functions_and_autoloads_from_user_configuration() {
    if !Path::new("/usr/bin/fish").exists() { return; }
    let root = Scratch::new("fish-autoload");
    let (home, startup, helper) = (root.0.join("home"), root.0.join("startup"), root.0.join("helper"));
    let config = home.join(".config/fish");
    std::fs::create_dir_all(&config).unwrap();
    let own = home.join("own-functions");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("ssh.fish"), "function ssh; printf autoload; end\n").unwrap();
    crate::io::executable(&helper, b"#!/bin/sh\nprintf bundled\n");
    let env = |key: &str| (key == "HOME").then(|| home.as_os_str().to_owned());
    for (text, expected) in [
        (String::new(), "bundled"),
        ("function ssh; printf configured; end\n".into(), "configured"),
        (format!("set -p fish_function_path '{}'\n", own.display()), "autoload"),
    ] {
        std::fs::write(config.join("config.fish"), text).unwrap();
        let (mut command, files) = prepare(Path::new("/usr/bin/fish"), &home, &startup, &helper, None,
            Some(&Integration::typed(&[])), None, &env, &|_| false);
        for (name, bytes) in files {
            let path = startup.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let output = command.env("HOME", &home).env("XDG_CONFIG_HOME", home.join(".config")).env("XDG_DATA_HOME", home.join(".local/share"))
            .args(["-c", "ssh"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }
}

/// A fish path variable is a list; empty and unset values use the XDG defaults when tmux is started.
#[test]
fn fish_tmux_wrapper_joins_data_directories_and_defaults_when_empty() {
    if !Path::new("/usr/bin/fish").exists() { return; }
    let root = Scratch::new("fish-data");
    let (home, startup, bin) = (root.0.join("home"), root.0.join("startup"), root.0.join("bin"));
    let config = home.join(".config/fish");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    crate::io::executable(&bin.join("tmux"), b"#!/bin/sh\nprintf '%s' \"$XDG_DATA_DIRS\"\n");
    let env = |key: &str| (key == "HOME").then(|| home.as_os_str().to_owned());
    for (setup, expected) in [
        ("set -gx XDG_DATA_DIRS /share/first /share/second", "/share/first:/share/second"),
        ("set -gx XDG_DATA_DIRS ''", "/usr/local/share:/usr/share"),
        ("set -e XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
    ] {
        std::fs::write(config.join("config.fish"), format!("{setup}\nset -gx PATH '{}' /usr/bin /bin\n", bin.display())).unwrap();
        let (mut command, files) = prepare(Path::new("/usr/bin/fish"), &home, &startup, &bin.join("tmux"), None,
            Some(&Integration::typed(&[]).native()), None, &env, &|_| false);
        for (name, bytes) in files {
            let path = startup.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let output = command.env("HOME", &home).env("XDG_CONFIG_HOME", home.join(".config")).env("XDG_DATA_HOME", home.join(".local/share"))
            .args(["-c", "tmux"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), format!("{}:{expected}", startup.display()));
    }
}

/// The helpers ssh installs on hosts come from where the app ships them, as files named by their platform: a Mac app's
/// `Contents/Resources/helper` (from its helper or its own binary), the directory beside a flat app's binary (the
/// iPhone's, gzipped: `<platform>.gz` is that platform's); without one (or an empty one), the helper itself for its own
/// platform.
#[test]
fn payloads_come_from_where_the_app_ships_them() {
    let root = Scratch::new("payloads");
    let touch = |file: &Path| {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "").unwrap();
    };
    let resources = root.0.join("Dispatch.app/Contents/Resources");
    let (app, helper) = (root.0.join("Dispatch.app/Contents/MacOS/Dispatch"), resources.join("dispatch-helper"));
    for file in [&app, &helper, &resources.join("helper/linux-x86_64"), &resources.join("helper/linux-aarch64")] {
        touch(file);
    }
    std::os::unix::fs::symlink("../dispatch-helper", resources.join("helper/darwin-universal")).unwrap();
    let phone = root.0.join("Phone.app/DispatchMobile");
    for file in [&phone, &root.0.join("Phone.app/helper/linux-x86_64.gz"), &root.0.join("build/dispatch-helper")] {
        touch(file);
    }
    std::fs::create_dir_all(root.0.join("build/helper")).unwrap();
    let payload = |platform: &str, path: PathBuf| SshPayload { platform: platform.into(), path: path.into_os_string().into_encoded_bytes() };
    let mac = vec![
        payload("darwin-universal", resources.join("helper/darwin-universal")),
        payload("linux-aarch64", resources.join("helper/linux-aarch64")),
        payload("linux-x86_64", resources.join("helper/linux-x86_64")),
    ];
    let own = if cfg!(target_os = "macos") { "darwin-universal" } else if cfg!(target_arch = "aarch64") { "linux-aarch64" } else { "linux-x86_64" };
    let build = root.0.join("build/dispatch-helper");
    let got = [&helper, &app, &phone, &build].map(|e| payloads(e).unwrap());
    assert_eq!(got, [mac.clone(), mac, vec![payload("linux-x86_64", root.0.join("Phone.app/helper/linux-x86_64.gz"))], vec![payload(own, build.clone())]]);
}

/// What a server a shell of the native integration starts gets, so that its shells read the same startup files (ssh
/// typed there goes through the helper): `reentry` is the integration's tmux function in Rust, for the servers whose
/// launch is not that function. The function itself, sourced in bash with a stand-in tmux that prints its
/// environment, gives the same values for an integrated environment and one without a user ZDOTDIR or data dirs.
#[test]
fn reentry_is_what_the_integrations_tmux_function_gives_its_server() {
    let scratch = Scratch::new("reentry");
    crate::io::executable(&scratch.0.join("tmux"), b"#!/bin/sh\nexec env\n");
    let helper=scratch.0.join("tmux");
    let helper=helper.to_str().unwrap();
    let posix = Integration::typed(&[]).native().posix;
    let names = ["DISPATCH_SSH_HELPER", "DISPATCH_SSH_STARTUP", "ZDOTDIR", "DISPATCH_SSH_ZDOTDIR", "XDG_DATA_DIRS"];
    let shell = |given: &[(&str, &str)]| -> Vec<(String, String)> {
        let out = std::process::Command::new("bash").arg("--noprofile").arg("--norc").arg("-c").arg(format!("{posix}tmux"))
            .env_clear().env("PATH", format!("{}:/usr/bin:/bin", scratch.0.display())).envs(given.iter().copied()).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        names.iter().filter_map(|name| text.lines().find_map(|line| line.strip_prefix(&format!("{name}="))).map(|v| (name.to_string(), v.to_owned()))).collect()
    };
    let rust = |given: &[(&str, &str)]| -> Vec<(String, String)> {
        let env = |key: &str| given.iter().find(|(k, _)| *k == key).map(|(_, v)| std::ffi::OsString::from(v));
        let mut got = reentry(&env, Path::new("/home/user"));
        got.sort_by_key(|(name, _)| names.iter().position(|n| n == name));
        got
    };
    let integrated = [("HOME", "/h"), ("DISPATCH_SSH_HELPER", helper), ("DISPATCH_SSH_STARTUP", "/r/startup"),
        ("DISPATCH_SSH_ZDOTDIR", "/h/zsh"), ("ZDOTDIR", "/h/zsh"), ("XDG_DATA_DIRS", "/opt/share")];
    let bare = [("HOME", "/h"), ("DISPATCH_SSH_HELPER", helper), ("DISPATCH_SSH_STARTUP", "/r/startup")];
    assert_eq!((rust(&integrated), rust(&bare)), (shell(&integrated), shell(&bare)));
    assert_eq!(rust(&bare), [("DISPATCH_SSH_HELPER", helper), ("DISPATCH_SSH_STARTUP", "/r/startup"), ("ZDOTDIR", "/r/startup"),
        ("DISPATCH_SSH_ZDOTDIR", "/h"), ("XDG_DATA_DIRS", "/r/startup:/usr/local/share:/usr/share")].map(|(k, v)| (k.to_owned(), v.to_owned())));
    assert_eq!(rust(&[("HOME", "/h")]), Vec::new(), "no integration, nothing to enter again");
}

/// The environment `command` starts with from the inherited `env`: what it sets, without what it removes, else `env`'s.
fn started<'a>(command: &'a std::process::Command, env: &'a dyn Fn(&str) -> Option<std::ffi::OsString>) -> impl Fn(&str) -> Option<std::ffi::OsString> + 'a {
    move |key| match command.get_envs().find(|(name, _)| *name == key) {
        Some((_, value)) => value.map(std::ffi::OsString::from),
        None => env(key),
    }
}

/// What a prepared shell enters again is what a native shell's tmux function gives once that shell has started: a real zsh
/// started as `prepare` starts one (its startup files, its environment over the inherited one), whose wrappers rewrite
/// DISPATCH_SSH_ZDOTDIR before anything runs, from the same inherited environment as reentry(started(prepared, ..)):
/// an inherited XDG_DATA_DIRS stays, an empty value counts as unset, an empty user ZDOTDIR is $HOME (never the startup
/// directory, whose .zshenv would then source itself). Needs zsh.
#[test]
fn reentry_of_a_prepared_shell_is_what_its_started_shells_tmux_function_gives() {
    if !Path::new("/usr/bin/zsh").exists() { return; }
    let scratch = Scratch::new("started");
    let (bin, startup, home, user) = (scratch.0.join("bin"), scratch.0.join("startup"), scratch.0.join("home"), scratch.0.join("user"));
    for dir in [&bin, &startup, &home, &user] { std::fs::create_dir_all(dir).unwrap(); }
    crate::io::executable(&bin.join("tmux"), b"#!/bin/sh\nexec env\n");
    let integration = Integration::typed(&[]).native();
    let names = ["DISPATCH_SSH_HELPER", "DISPATCH_SSH_STARTUP", "ZDOTDIR", "DISPATCH_SSH_ZDOTDIR", "XDG_DATA_DIRS"];
    let (home, user) = (home.to_str().unwrap(), user.to_str().unwrap());
    for inherited in [
        vec![("HOME", home), ("XDG_DATA_DIRS", "/opt/share:/usr/share"), ("ZDOTDIR", user)],
        vec![("HOME", home), ("XDG_DATA_DIRS", ""), ("DISPATCH_SSH_ZDOTDIR", "")],
        vec![("HOME", home), ("ZDOTDIR", "")],
    ] {
        let env = |key: &str| inherited.iter().find(|(k, _)| *k == key).map(|(_, v)| std::ffi::OsString::from(v));
        let (prepared, files) = prepare(Path::new("/usr/bin/zsh"), Path::new(home), &startup, &bin.join("tmux"),
            None, Some(&integration), None, &env, &|_| false);
        for (name, bytes) in &files { std::fs::write(startup.join(name), bytes).unwrap(); }
        // The shell as the process starts it, its startup run, then tmux (the stand-in) in it.
        let mut shell = std::process::Command::new(prepared.get_program());
        shell.args(prepared.get_args()).arg("-c").arg("tmux").env_clear().envs(inherited.iter().copied());
        for (key, value) in prepared.get_envs() { match value { Some(value) => { shell.env(key, value); } None => { shell.env_remove(key); } } }
        shell.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        let text = String::from_utf8(shell.output().unwrap().stdout).unwrap();
        let seen: Vec<(String, String)> = names.iter().filter_map(|name| text.lines().find_map(|line| line.strip_prefix(&format!("{name}="))).map(|v| (name.to_string(), v.to_owned()))).collect();
        let mut entered = reentry(&started(&prepared, &env), Path::new(home));
        entered.sort_by_key(|(name, _)| names.iter().position(|n| n == name));
        assert_eq!(entered, seen, "inherited {inherited:?}");
    }
}

/// No environment entered again ever names the startup directory as the user's ZDOTDIR: a zsh started there would source its
/// own .zshenv forever. Every way the helper's environment can name (or not) a user ZDOTDIR, for zsh and bash.
#[test]
fn no_reentry_names_the_startup_directory_as_the_users_zdotdir() {
    let integration = Integration::typed(&[]).native();
    let startup = "/r/startup";
    let values = [None, Some(""), Some("/h/zsh"), Some(startup)];
    for shell in ["/bin/zsh", "/bin/bash"] { for zdotdir in values { for dispatch in values { for ghostty in values {
        let inherited = [("HOME", Some("/h")), ("ZDOTDIR", zdotdir), ("DISPATCH_SSH_ZDOTDIR", dispatch), ("GHOSTTY_ZSH_ZDOTDIR", ghostty)];
        let env = |key: &str| inherited.iter().find(|(k, _)| *k == key).and_then(|(_, v)| v.map(std::ffi::OsString::from));
        let (prepared, _) = prepare(Path::new(shell), Path::new("/h"), Path::new(startup), Path::new("/app/dispatch-helper"),
            None, Some(&integration), None, &env, &|_| false);
        let entered = reentry(&started(&prepared, &env), Path::new("/h"));
        let user = entered.iter().find(|(name, _)| name == "DISPATCH_SSH_ZDOTDIR").map(|(_, v)| v.as_str());
        assert!(user.is_some_and(|user| user != startup && !user.is_empty()), "{shell} {inherited:?}: {user:?}");
    }}}}
}

/// A shell in the helper's terminal gets Ghostty's shell integration with the features 0.1.9's terminal turned on
/// (TerminalRuntime's `shell-integration-features = no-cursor,no-sudo,title,no-ssh-env,no-ssh-terminfo,no-path`): its
/// title only. With cursor or path on, the prompt's cursor became a blinking bar and the integration changed PATH.
#[test]
fn a_shell_gets_only_the_title_feature_of_ghosttys_integration() {
    let integration = Integration::typed(&[]).native();
    let env = |key: &str| (key == "HOME").then(|| std::ffi::OsString::from("/h"));
    for integration in [None, Some(&integration)] {
        let (prepared, _) = prepare(Path::new("/bin/zsh"), Path::new("/h"), Path::new("/s"), Path::new("/helper"), None, integration,
            Some(Path::new("/app/Contents/Resources/ghostty")), &env, &|_| true);
        let features = prepared.get_envs().find(|(key, _)| *key == "GHOSTTY_SHELL_FEATURES").and_then(|(_, value)| value);
        assert_eq!(features, Some("title".as_ref()));
    }
}

/// On a Mac a local terminal runs login(1) before its shell, as 0.1.9's did beside it (the renderer's own terminal ran
/// `/usr/bin/login [-q] -flp <user> ...` around its client, Vendor/Term Launch.exec, while the helper started the shell
/// itself): login prints the "Last login" line unless ~/.hushlogin is there, and the shell is the started process, with
/// its own arguments and environment, never login's child (login is root's: the helper may not inspect it, so an idle
/// shell under it read as busy and a tmux client typed in it could not be verified). The stand-in login here prints
/// what it was given.
#[test]
fn a_macs_local_shell_runs_after_login_as_the_started_process() {
    let scratch = Scratch::new("login");
    let (home, fake) = (scratch.0.join("home"), scratch.0.join("login"));
    std::fs::create_dir_all(&home).unwrap();
    crate::io::executable(&fake, b"#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
    let run = |quiet: bool| {
        if quiet { std::fs::write(home.join(".hushlogin"), b"").unwrap(); }
        let mut shell = std::process::Command::new("/bin/sh");
        shell.args(["-c", "echo shell $$ $KEPT $HOME $0 $1", "zero", "one"]).env("HOME", &home).env("KEPT", "1");
        let started = login(shell, &fake).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let pid = started.id();
        let user = String::from_utf8(std::process::Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
        let text = String::from_utf8(started.wait_with_output().unwrap().stdout).unwrap();
        (text.lines().map(str::to_owned).collect::<Vec<_>>(), user.trim().to_owned(), pid)
    };
    let (words, user, pid) = run(false);
    let shell = format!("shell {pid} 1 {} zero one", home.to_str().unwrap());
    assert_eq!(words, ["-flp", &user, "/usr/bin/true", &shell]);
    let (words, _, pid) = run(true);
    let shell = format!("shell {pid} 1 {} zero one", home.to_str().unwrap());
    assert_eq!(words, ["-q", "-flp", &user, "/usr/bin/true", &shell]);
}
