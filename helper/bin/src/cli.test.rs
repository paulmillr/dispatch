use super::*;
use std::io;

/// A detach is decided once the broker says so: a cleanup failing after it is noted and the detach still stands (the
/// app's ssh.detach waits for its answer); an exit or an error keeps its first error.
#[test]
fn a_detach_stands_when_its_cleanup_fails() {
    let failed = || Err(io::ErrorKind::NotConnected.into());
    let outcomes = [(Ok(0), failed(), true), (Ok(0), Ok(()), true), (Ok(3), failed(), false), (Ok(3), Ok(()), false), (Err(io::ErrorKind::Other.into()), failed(), true)];
    let settled = outcomes.map(|(result, cleanup, detached)| settle(result, cleanup, detached).map_err(|e| e.kind()));
    assert_eq!(settled, [Ok(0), Ok(0), Err(io::ErrorKind::NotConnected), Ok(3), Err(io::ErrorKind::Other)]);
}

/// A reconnect's authentication calls its local itself (the terminal it makes, its view of it, its kill): none of their
/// results is held for the host, which never made those calls, whatever their outcome; the host's own traffic is held.
/// The view's Ok result once was, and the host's capture held a result no call of its explains.
#[test]
fn a_reconnects_authentication_holds_none_of_its_own_results_for_the_host() {
    use messages::api::{Envelope, EnvelopeCall, EnvelopeNotify, EnvelopeResult, Outcome, PtyUpdate, notify};
    let (create, view, retiring) = (2, 3, 4);
    let result = |call, outcome: &Outcome| Envelope::Result(EnvelopeResult { route: 0, call, outcome: outcome.clone() });
    for outcome in [Outcome::Ok(Vec::new()), Outcome::Error("refused".into())] {
        assert_eq!(authentication_heard(result(create, &outcome), create, None, None), Authentication::Created(outcome.clone()));
        assert_eq!(authentication_heard(result(view, &outcome), create, Some(view), None), Authentication::Viewed(outcome.clone()));
        assert_eq!(authentication_heard(result(retiring, &outcome), create, Some(view), Some(retiring)), Authentication::Retired(outcome.clone()));
        let other = result(9, &outcome);
        assert_eq!(authentication_heard(other.clone(), create, Some(view), Some(retiring)), Authentication::Host(other));
    }
    let state = |object, status| {
        let value = messages::api::Notify::Pty(notify::Pty::State(PtyUpdate { object, version: 1, state: None, final_state: None, status }));
        let (part, notify) = value.id();
        Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: value.encoded() })
    };
    assert_eq!(authentication_heard(state(view::FIRST, Some(0)), create, Some(view), None), Authentication::Ended(Some(0)));
    assert_eq!(authentication_heard(state(7, Some(0)), create, Some(view), None), Authentication::Dropped);
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 3, part: 2, command: 0, params: Vec::new() });
    assert_eq!(authentication_heard(call.clone(), create, Some(view), None), Authentication::Host(call));
}

/// 0.1.9 MobileTransport/HostConnection.swift:163 watches each session's closed(), including replacements.
/// A retained helper login must likewise report EOF on its second carrier, not just the first.
#[test]
fn a_reopened_ssh_carriers_loss_is_reported_to_its_local() {
    use crate::surface::Link;
    use messages::api::{self as a, Envelope, Notify, notify};
    use std::os::unix::net::UnixStream;
    let (parent, stream) = UnixStream::pair().unwrap();
    let mut parent = crate::surface::pipe(parent).unwrap();
    let mut door = view::Door::default();
    door.parent = Some(crate::surface::pipe(stream).unwrap());
    for attempt in 0..3 {
        if attempt > 0 {
            // Reopen leaves recovery present; only a pending explicit detach already reported its end.
            let recovery = door.recovery.as_mut().unwrap();
            recovery.phase = if attempt == 1 { view::Phase::Authenticating } else { view::Phase::Detaching };
        }
        let (stream, carrier) = UnixStream::pair().unwrap();
        let mut client = view::Client { remote: crate::relay::Remote::Attached(crate::surface::pipe(stream).unwrap()),
            start: std::time::Instant::now(), serial: view::CALLS, pty: None, mux: None,
            journal: Default::default(), door, owed: Default::default() };
        drop(carrier);
        assert!(client.poll(&[], None).unwrap().is_none(), "carrier EOF is observed on attempt {attempt}");
        assert!(matches!(lost(&mut client, io::ErrorKind::UnexpectedEof.into()).unwrap(), view::Disposition::Detached));
        let fds = parent.descriptors().into_iter().map(|(fd,r,w)| (fd.host().unwrap(),r,w)).collect::<Vec<_>>();
        let ready = crate::io::wait_on(&fds, Some(0));
        let got = parent.receive(0, &ready).unwrap().unwrap();
        if attempt < 2 {
            assert!(matches!(&got[..], [Envelope::Notify(n)] if matches!(Notify::read(n.part,n.notify,&n.data),
                Some(Notify::Ssh(notify::Ssh::Ended(a::SshEnded {route:0,..}))))), "loss {attempt} must report ssh.ended; got {got:?}");
        } else { assert!(got.is_empty(), "an explicit detach already reported its end; got {got:?}"); }
        assert!(!client.door.closed, "network loss retains the login");
        door = client.door;
    }
}

/// The first process read can still see the shell. A fast login may already have its authenticated master
/// by the next read. An independently captured pre-spawn scope is still a baseline, never the master itself.
#[test]
fn a_fast_mosh_login_keeps_its_verified_pre_spawn_scope() {
    let invocation = messages::api::SshDestination {
        executable: "/usr/bin/ssh".into(), destination: "local-fixture".into(), ..Default::default()
    };
    let consent = |user: &str| crate::parts::permission::consent(&invocation,
        &format!("hostname localhost\nuser {user}\nport 22\n")).unwrap();
    let before = consent("one");
    let changed = consent("two");
    assert!(check_login_scope(None, || None, Some(before.clone())).is_err(), "unknown baseline cannot authorize a scope");
    assert!(check_login_scope(None, || Some(before.clone()), Some(changed.clone())).is_err(), "a changed account is refused");
    assert!(check_login_scope(Some(Some(changed)), || panic!("a live scope already exists"), Some(before.clone())).is_err());
    assert!(check_login_scope(Some(None), || panic!("the early observation refused consent"), Some(before.clone())).is_err());
    assert_eq!(check_login_scope(None, || Some(before.clone()), Some(before.clone())).unwrap(), Some(before));
}

/// A mosh login reads its scope from the ssh it started while that authenticates, then from the master that ssh went
/// on as (OpenSSH's ControlPersist: once authenticated its master goes on in the background and the ssh started ends,
/// its socket there a moment before). The ssh started ending between the look that found it running and the read of
/// it is that hand-over: the master is read, as when it had ended before the look. Read as nothing, the login's scope
/// after authentication was none where the one before it was the connection's, and a typed mosh ended "The SSH
/// account or configuration changed during authentication" with nothing changed.
#[test]
fn a_mosh_logins_ssh_that_ends_while_it_is_read_is_read_as_the_master_it_went_on_as() {
    let spawn = |seconds: &str| std::process::Command::new("sleep").arg(seconds).spawn().unwrap();
    let (mut started, mut master) = (spawn("61"), spawn("62"));
    let (ending, going_on) = (started.id(), master.id());
    // Both fixture processes represent already running SSH images, not their pre-exec child.
    crate::process::spawned(ending);
    crate::process::spawned(going_on);
    let read = |pid: u32| {
        if pid == ending {
            // It ends now: after the look, before the read (not reaped: its launcher's child still, as there).
            crate::ssh::signal(pid, 9).unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while crate::process::identity(pid).is_ok() { assert!(std::time::Instant::now() < until, "the ssh started ends"); std::thread::yield_now(); }
        }
        let process = crate::process::identity(pid).ok()?;
        Some((pid, crate::process::arguments(&process).ok()?))
    };
    let read_as = mastering(Some(&mut started), || Some(going_on), read);
    let _ = (master.kill(), master.wait(), started.wait());
    assert_eq!(read_as, Some((going_on, vec!["sleep".to_string(), "62".to_string()])));
}
