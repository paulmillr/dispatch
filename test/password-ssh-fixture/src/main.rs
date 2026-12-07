//! `password-ssh-fixture ROOT HOME`: a real SSH server on 127.0.0.1 that takes the password `s3cret` of user `phone`
//! (upstream 0.1.10 Mobile/Transport/Core/tests/engine.rs `Server::auth_password`) and runs each exec request's command
//! with `/bin/sh -c` in HOME, as the fixture sshd runs it, with that command's real exit status. It writes
//! ROOT/profile.json ({port, user, password, hostKey}) once it listens and ends, with every command it started, once
//! ROOT/stop exists. Test only.
use russh::server::{self, Auth, Msg};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn reject() -> Auth {
    Auth::Reject { proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])), partial_success: false }
}

struct Handler {
    root: PathBuf,
    home: PathBuf,
    channels: BTreeMap<ChannelId, Channel<Msg>>,
    /// Every command's process group, ended with the fixture.
    groups: Arc<Mutex<Vec<i32>>>,
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == "phone" && password == "s3cret" { Auth::Accept } else { reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut server::Session) -> Result<(), Self::Error> {
        reply.accept().await;
        self.channels.insert(channel.id(), channel);
        Ok(())
    }

    async fn exec_request(&mut self, id: ChannelId, command: &[u8], session: &mut server::Session) -> Result<(), Self::Error> {
        let Some(channel) = self.channels.remove(&id) else { return session.channel_failure(id) };
        let log = std::fs::File::options().create(true).append(true).open(self.root.join("helper.log"))?;
        let mut child = tokio::process::Command::new("/bin/sh")
            .arg("-c").arg(String::from_utf8_lossy(command).into_owned())
            .env("HOME", &self.home).env("BASH_ENV", "/dev/null").env("ENV", "/dev/null").current_dir(&self.home)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::from(log)).process_group(0).kill_on_drop(true).spawn()?;
        if let Some(pid) = child.id() { self.groups.lock().unwrap().push(pid as i32); }
        let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (mut from, mut to) = tokio::io::split(channel.into_stream());
        let handle = session.handle();
        session.channel_success(id)?;
        tokio::spawn(async move {
            let input = tokio::spawn(async move { let _ = tokio::io::copy(&mut from, &mut stdin).await; });
            let _ = tokio::io::copy(&mut stdout, &mut to).await;
            let status = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(255);
            input.abort();
            let _ = handle.exit_status_request(id, status as u32).await;
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        });
        Ok(())
    }
}

fn main() {
    let arguments: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    assert_eq!(arguments.len(), 2, "password-ssh-fixture ROOT HOME");
    let (root, home) = (arguments[0].clone(), arguments[1].clone());
    std::fs::create_dir(&root).unwrap();
    let host = root.join("host");
    assert!(std::process::Command::new("/usr/bin/ssh-keygen").args(["-q", "-t", "ed25519", "-C", "", "-N", "", "-f"]).arg(&host)
        .status().unwrap().success());
    let public = std::fs::read_to_string(root.join("host.pub")).unwrap();
    let host_key = public.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
    let config = Arc::new(server::Config {
        keys: vec![russh::keys::load_secret_key(&host, None).unwrap()],
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::ZERO),
        methods: MethodSet::from(&[MethodKind::Password][..]),
        ..Default::default()
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let groups = Arc::new(Mutex::new(Vec::new()));
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepting, logs, owned) = (root.clone(), home.clone(), groups.clone());
    runtime.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let handler = Handler { root: accepting.clone(), home: logs.clone(), channels: BTreeMap::new(), groups: owned.clone() };
            let config = config.clone();
            tokio::spawn(async move { if let Ok(session) = server::run_stream(config, stream, handler).await { let _ = session.await; } });
        }
    });
    let profile = format!("{{\"port\":{port},\"user\":\"phone\",\"password\":\"s3cret\",\"hostKey\":{host_key:?}}}");
    std::fs::write(root.join("profile.tmp"), profile).unwrap();
    std::fs::rename(root.join("profile.tmp"), root.join("profile.json")).unwrap();
    while !root.join("stop").exists() { std::thread::sleep(Duration::from_millis(50)); }
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
    for group in groups.lock().unwrap().iter() { unsafe { kill(-group, 9); } }
    runtime.shutdown_timeout(Duration::from_secs(2));
}
