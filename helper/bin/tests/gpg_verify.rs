//! files.git `verify-commit` through the shipped helper with a real gpg: the user's GnuPG configuration asks for every
//! kind of key lookup (a key server, auto-key-retrieve, WKD, auto-key-import), yet a signature by an unknown signer
//! stays unknown and nothing that could reach the network starts. The configuration's `dirmngr-program` is a stand-in
//! that leaves a mark when started; a check run as plain git does shows the configuration would start it.
//!
//! Needs git and gpg (2.1 or later); skipped without them. Throwaway GnuPG homes, a fictional signer.
//! cargo test -p dispatch-helper --test gpg_verify
use messages::api::{self, Call, Envelope, EnvelopeCall, Notify, Outcome, commands, notify};
use dispatch_helper::{io, surface::envelopes};
use std::{
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const SIGNER: &str = "Sam Example <sam@example.com>";

fn found(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from))
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

/// The test's folder, its GnuPG homes' daemons ended and the folder removed whatever happens.
struct Scene {
    root: PathBuf,
    gpgconf: Option<PathBuf>,
    homes: Vec<PathBuf>,
}

impl Drop for Scene {
    fn drop(&mut self) {
        for home in &self.homes {
            if let Some(gpgconf) = &self.gpgconf {
                let _ = Command::new(gpgconf).arg("--homedir").arg(home).args(["--kill", "all"]).status();
            }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Scene {
    /// A GnuPG home (0700) whose gpg.conf is `conf`.
    fn home(&mut self, name: &str, conf: &str) -> PathBuf {
        let home = self.root.join(name);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(home.join("gpg.conf"), conf).unwrap();
        self.homes.push(home.clone());
        home
    }
}

fn run(command: &mut Command) -> String {
    let output = command.stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// One `files.git` request to a stdio helper whose environment is `PATH`, `HOME` and `GNUPGHOME`; its result's status
/// and output.
fn verify(scene: &Scene, path: &str, gnupg: &Path, repository: &Path, hash: &str) -> api::GitSignatureCheck {
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};
    struct Owned(std::process::Child);
    impl Drop for Owned {
        fn drop(&mut self) { if !matches!(self.0.try_wait(), Ok(Some(_))) { let _ = self.0.kill(); } let _ = self.0.wait(); }
    }
    let mut child = Owned(Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
        .arg("local").env_clear().env("PATH", path).env("HOME", scene.root.join("home"))
        .env("DISPATCH_TEST_ROOT", scene.root.join("state")).env("GNUPGHOME", gnupg)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap());
    let (mut input, mut output) = (child.0.stdin.take().unwrap(), child.0.stdout.take().unwrap());
    io::nonblocking(output.as_raw_fd()).unwrap();
    let params = api::GitOpenParams { object: 1, key: api::GitKey {
        root: repository.as_os_str().as_encoded_bytes().to_vec(),
        item: api::GitItem::Signature(api::GitItemSignature { hash: hash.into() }),
    }};
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| Envelope::Call(EnvelopeCall {
        route: 0, call: 1, part: commands::GitOpen::PART, command: commands::GitOpen::ID, params: params.encoded()
    }).write(out));
    input.write_all(&bytes).unwrap();
    let start = Instant::now();
    let mut buffer = Vec::new();
    let check = loop {
        assert!(start.elapsed() < Duration::from_secs(30), "the signature check never finished");
        if !io::wait(&[(output.as_raw_fd(), false)], Some(100))[0].0 { continue; }
        let mut bytes = [0; 8192];
        let n = match output.read(&mut bytes) {
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            result => result.unwrap(),
        };
        assert!(n > 0, "the helper ended before checking the signature");
        buffer.extend_from_slice(&bytes[..n]);
        let mut check = None;
        for envelope in envelopes(&mut buffer).unwrap() {
            match envelope {
                Envelope::Notify(n) => if let Some(Notify::Git(notify::Git::State(state))) = Notify::read(n.part, n.notify, &n.data) {
                    assert!(state.error.is_none(), "{state:?}");
                    if let Some(api::GitState::Signature(value)) = state.state { check = Some(value); }
                },
                Envelope::Result(result) => assert!(matches!(result.outcome, Outcome::Ok(_)), "{result:?}"),
                _ => {}
            }
        }
        if let Some(check) = check { break check; }
    };
    drop(input);
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() { assert!(status.success()); break; }
        assert!(Instant::now() < end, "the helper did not end after its input closed");
        std::thread::sleep(Duration::from_millis(5));
    }
    check
}

#[test]
fn an_unknown_signer_stays_unknown_and_nothing_reaches_for_the_network() {
    if isolation::isolated() { return; }
    let (Some(git), Some(gpg)) = (found("git"), found("gpg")) else {
        eprintln!("skipped: needs git and gpg");
        return;
    };
    let gpgconf = gpg.parent().map(|directory| directory.join("gpgconf")).filter(|path| path.is_file());
    // Short: gpg's socket names must fit in sockaddr_un.
    let root = isolation::sockets().join(format!("dg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::create_dir_all(root.join("state")).unwrap();
    let mut scene = Scene { root: root.clone(), gpgconf, homes: Vec::new() };

    // The signer's own home makes a key and signs a commit with it.
    let signer = scene.home("signer", "");
    let gpg_in = |home: &Path| {
        let mut command = Command::new(&gpg);
        command.env("GNUPGHOME", home).arg("--batch");
        command
    };
    run(gpg_in(&signer).args(["--passphrase", "", "--quick-gen-key", SIGNER, "ed25519", "sign", "never"]));
    let listed = run(gpg_in(&signer).args(["--list-keys", "--with-colons"]));
    let fingerprint = listed.lines().find_map(|line| line.strip_prefix("fpr:")).unwrap().trim_matches(':').to_owned();
    let repository = root.join("repository");
    std::fs::create_dir_all(&repository).unwrap();
    let git_in = || {
        let mut command = Command::new(&git);
        command
            .current_dir(&repository)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=Sam Example", "-c", "user.email=sam@example.com"]);
        command
    };
    run(git_in().args(["init", "-q"]));
    std::fs::write(repository.join("notes.txt"), "signed\n").unwrap();
    run(git_in().args(["add", "notes.txt"]));
    let signing = [format!("user.signingkey={fingerprint}"), format!("gpg.program={}", gpg.display())];
    run(git_in().env("GNUPGHOME", &signer).args(["-c", &signing[0], "-c", &signing[1], "commit", "-q", "-S", "-m", "Signed"]));
    let hash = run(git_in().args(["rev-parse", "HEAD"])).trim().to_owned();

    // The user's configuration asks for every lookup; its dirmngr is a stand-in that leaves a mark.
    let mark = root.join("dirmngr-started");
    let dirmngr = root.join("dirmngr");
    std::fs::write(&dirmngr, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 1\n", mark.display())).unwrap();
    std::fs::set_permissions(&dirmngr, std::fs::Permissions::from_mode(0o755)).unwrap();
    let conf = format!(
        "keyserver hkps://keys.example.invalid\nkeyserver-options auto-key-retrieve honor-keyserver-url\n\
         auto-key-retrieve\nauto-key-locate wkd,keyserver\nauto-key-import\ndirmngr-program {}\n",
        dirmngr.display()
    );
    let user = scene.home("user", &conf);

    // The configuration is effective: plain git starts that dirmngr for the unknown signer.
    let plain = Command::new(&git)
        .current_dir(&repository)
        .env("GNUPGHOME", &user)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", &signing[1], "verify-commit", "--raw", &hash])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(mark.exists(), "this gpg would not start dirmngr for {conf}: {}", String::from_utf8_lossy(&plain.stderr));
    std::fs::remove_file(&mark).unwrap();

    let mut path = std::env::join_paths([git.parent().unwrap(), gpg.parent().unwrap()]).unwrap();
    path.push(":/usr/bin:/bin");
    let path = path.into_string().unwrap();
    let check = verify(&scene, &path, &user, &repository, &hash);
    assert_eq!(check.verdict, api::GitVerdict::UNKNOWN_KEY, "{check:?}");
    assert_ne!(check.verdict, api::GitVerdict::GOOD, "{check:?}");
    assert!(!mark.exists(), "dirmngr started: {}", std::fs::read_to_string(&mark).unwrap_or_default());
    // Nothing was imported: the keyring is as empty as before.
    let keys = Command::new(&gpg).env("GNUPGHOME", &user).args(["--batch", "--list-keys", "--with-colons"]).output().unwrap();
    assert!(!String::from_utf8_lossy(&keys.stdout).contains("fpr:"), "a key was imported");

    // An installed key still checks: the signer's public key imported into another such home.
    let known = scene.home("known", &conf);
    let public = run(gpg_in(&signer).args(["--armor", "--export", &fingerprint]));
    let mut import = gpg_in(&known).arg("--import").stdin(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    import.stdin.take().unwrap().write_all(public.as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
    let check = verify(&scene, &path, &known, &repository, &hash);
    assert_eq!(check.verdict, api::GitVerdict::GOOD, "{check:?}");
    assert_eq!(check.signer.as_deref(), Some(SIGNER), "{check:?}");
    assert_eq!(check.key.as_deref(), Some(fingerprint.as_str()), "{check:?}");
    assert!(!mark.exists(), "dirmngr started");
}

#[test]
fn the_helper_named_as_gpg_only_ever_checks_a_signature() {
    // Set by the helper for git alone: with it, any other invocation (a helper start, a signing request) exits 2 and
    // runs nothing.
    for args in [&["--stdio"][..], &["--status-fd=1", "-bsau", "0123456789ABCDEF"], &[]] {
        let output = Command::new(env!("CARGO_BIN_EXE_dispatch-helper"))
            .args(args)
            .env("DISPATCH_HELPER_GPG", "/nonexistent/gpg")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("the signature was not checked"), "{args:?}");
    }
}
