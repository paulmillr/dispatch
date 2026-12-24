use super::*;
use messages::api::Call;
use std::io::{Read, Write};

/// The viewer's socket (`Door`): a local that connects hears at once the viewer's latest state of each kind and the
/// questions no local answered yet, then each change; what it sends comes out of `step`, an answer settling its
/// question; a newer local replaces it, the one before hearing why, its connection ended; its own route's ssh.close
/// closes it.
#[test]
fn the_newest_local_at_the_door_hears_the_state_and_open_questions_and_replaces_the_one_before() {
    use messages::api::{self as a, EnvelopeCall, EnvelopeNotify, EnvelopeResult, Outcome, commands as c, notify};
    use std::os::unix::net::UnixStream;
    let root = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("door-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("ssh.sock");
    let mut door = Door::bind(&path).unwrap();
    let mut journal = crate::view::journal::Journal::default();
    let own = |n: &a::Notify| Envelope::Notify(EnvelopeNotify { route: 0, part: n.id().0, notify: n.id().1, data: n.encoded() });
    let connecting = |destination: &str| a::Notify::Ssh(notify::Ssh::Connecting(a::SshConnecting { route: 0, scope: a::SshDestination { destination: destination.into(), ..Default::default() }, pid: 7 }));
    let opened = a::Notify::Ssh(notify::Ssh::Opened(a::SshOpened { route: 0, destination: "host".into(), pid: 7, ..Default::default() }));
    let replaced = a::Notify::Ssh(notify::Ssh::Ended(a::SshEnded { route: 0, why: "another local connected".into(), ..Default::default() }));
    let request = a::PermissionRequest { scope: Default::default(), parent: 0 }.encoded();
    let question = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: c::PermissionAsk::PART, command: c::PermissionAsk::ID, params: request.clone() });
    let answer = Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(Vec::new()) });
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: c::SshHost::PART, command: c::SshHost::ID, params: a::SshHostParams {}.encoded() });
    let connect = || {
        let (_directory, address) = crate::surface::socket(&path).unwrap();
        let stream = UnixStream::connect(address).unwrap();
        stream.set_nonblocking(true).unwrap();
        stream
    };
    let step = |door: &mut Door| {
        let ready = crate::io::wait_on(&door.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(), Some(1000));
        door.step(0, &ready)
    };
    let send = |stream: &mut UnixStream, envelope: &Envelope| {
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| envelope.write(out));
        stream.write_all(&bytes).unwrap();
    };
    // What came on `stream` so far, and whether it ended.
    let heard = |stream: &mut UnixStream| {
        let (mut bytes, mut chunk) = (Vec::new(), [0; 4096]);
        let ended = loop {
            match stream.read(&mut chunk) {
                Ok(0) => break true,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break false,
                Err(e) => panic!("{e}"),
            }
        };
        (crate::surface::exchange(&mut bytes).unwrap(), ended)
    };
    door.say(&mut journal, 0, &connecting("typed")).unwrap();
    let mut first = connect();
    assert_eq!(step(&mut door), Vec::new());
    door.say(&mut journal, 0, &connecting("resolved")).unwrap();
    assert_eq!(door.ask::<c::PermissionAsk>(&mut journal, 0, request).unwrap(), 1);
    assert_eq!(heard(&mut first), (vec![own(&connecting("typed")), own(&connecting("resolved")), question.clone()], false));
    let mut second = connect();
    assert_eq!(step(&mut door), Vec::new());
    assert_eq!((heard(&mut first), heard(&mut second)), ((vec![own(&replaced)], true), (vec![question, own(&connecting("resolved"))], false)));
    send(&mut second, &answer);
    assert_eq!(step(&mut door), vec![answer]);
    door.say(&mut journal, 0, &opened).unwrap();
    let mut third = connect();
    assert_eq!(step(&mut door), Vec::new());
    send(&mut third, &call);
    assert_eq!(step(&mut door), vec![call]);
    assert_eq!((heard(&mut second), heard(&mut third)), ((vec![own(&opened), own(&replaced)], true), (vec![own(&connecting("resolved")), own(&opened)], false)));
    // Its own route's ssh.close ends the viewer (`closed`); one on the host's route is the host's.
    let close = |route| Envelope::Call(EnvelopeCall { route, call: 2, part: c::SshClose::PART, command: c::SshClose::ID, params: a::SshRoute::default().encoded() });
    send(&mut third, &close(1));
    assert_eq!((step(&mut door), door.closed), (vec![close(1)], false));
    send(&mut third, &close(0));
    assert_eq!((step(&mut door), door.closed), (Vec::new(), true));
    drop(door);
    assert!(!path.exists(), "the socket goes with its door");
    std::fs::remove_dir_all(root).unwrap();
}

/// A run directory there already is an ended process's leftover (a stale master socket) and is replaced, nothing left
/// under the hidden name; one a running helper holds (its `lock`) is not taken.
#[test]
fn a_leftover_run_directory_is_replaced_and_a_held_one_refused() {
    use std::os::fd::AsRawFd;
    unsafe extern "C" { fn flock(fd: i32, operation: i32) -> i32; }
    let root = std::path::PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(format!("door-left-{}", std::process::id()));
    let names = |root: &std::path::Path| { let mut v: Vec<_> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v };
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("master"), b"").unwrap();
    let door = Door::bind(&root.join("ssh.sock")).unwrap();
    let hidden = root.with_file_name(format!(".door-left-{}", std::process::id()));
    assert_eq!((names(&root), hidden.exists()), (vec!["ssh.sock".to_string()], false));
    drop(door);
    let lock = std::fs::File::create(root.join("lock")).unwrap();
    // SAFETY: an open descriptor; LOCK_EX, released when the file closes.
    assert_eq!(unsafe { flock(lock.as_raw_fd(), 2) }, 0);
    let refused = Door::bind(&root.join("ssh.sock")).map(drop).map_err(|e| e.to_string());
    assert_eq!((refused, names(&root), hidden.exists()), (Err(format!("{} belongs to a running helper", root.display())), vec!["lock".to_string()], false));
    drop(lock);
    std::fs::remove_dir_all(root).unwrap();
}

/// A login whose host's link broke goes offline (Door::offline): the local connected then hears its route ended, as
/// before; a local that connects later to reconnect through it hears its state without that end (it would take the
/// login for gone and fail the reconnect: "unexpected end of file"), and the login waits as a detached one does.
#[test]
fn an_offline_login_says_its_end_once_and_waits_detached() {
    use messages::api::{self as a, EnvelopeNotify, notify};
    let mut door = Door::default();
    let mut journal = crate::view::journal::Journal::default();
    let own = |n: &a::Notify| Envelope::Notify(EnvelopeNotify { route: 0, part: n.id().0, notify: n.id().1, data: n.encoded() });
    let opened = a::Notify::Ssh(notify::Ssh::Opened(a::SshOpened { route: 0, destination: "host".into(), pid: 7, ..Default::default() }));
    door.say(&mut journal, 0, &opened).unwrap();
    door.offline(&mut journal, 1, "unexpected end of file".into()).unwrap();
    assert_eq!((door.said.clone(), door.recovery.as_ref().map(|r| (r.phase, r.detaches.len(), r.open.is_some()))), (vec![own(&opened)], Some((Phase::Detaching, 0, false))));
}

/// The parent's authenticated replacement master uses ssh.opened's existing field; it belongs only to this accepted
/// local generation and is not forwarded to the remote host as an app notification.
#[test]
fn a_detached_login_uses_its_parents_master_only_for_that_recovery() {
    use messages::api::{self as a, EnvelopeCall, EnvelopeNotify, Notify, commands, notify};
    let (mut parent, stream) = std::os::unix::net::UnixStream::pair().unwrap();
    parent.set_nonblocking(true).unwrap();
    let mut door = Door { parent: Some(crate::surface::pipe(stream).unwrap()), generation: 7,
        recovery: Some(Recovery { phase: Phase::Detached, detaches: Vec::new(), open: None, master: None }), ..Default::default() };
    let notice = Notify::Ssh(notify::Ssh::Opened(a::SshOpened { route: 0, master: Some("/run/replacement/master".into()), ..Default::default() }));
    let (part, notify) = notice.id();
    let opened = Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: notice.encoded() });
    let params = a::SshOpenParams { launcher: Some(Default::default()), ..Default::default() };
    let call = Envelope::Call(EnvelopeCall { route: 0, call: 9, part: commands::SshOpen::PART, command: commands::SshOpen::ID, params: params.encoded() });
    let mut bytes = Vec::new();
    for envelope in [opened, call] { messages::wire::sized(&mut bytes, |out| envelope.write(out)); }
    parent.write_all(&bytes).unwrap();
    let fds = || door.descriptors().iter().map(|(fd,r,w)| (fd.host().unwrap(),*r,*w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds(), Some(1000));
    assert!(door.step(0, &ready).is_empty());
    let recovery = door.recovery.as_ref().unwrap();
    assert_eq!(recovery.master.as_deref(), Some("/run/replacement/master"));
    assert_eq!(recovery.open.as_ref().map(|p| (p.generation, p.call.call)), Some((7, 9)));
    drop(parent);
    let fds = door.descriptors().iter().map(|(fd,r,w)| (fd.host().unwrap(),*r,*w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(1000));
    door.step(1, &ready);
    assert!(door.recovery.as_ref().unwrap().master.is_none());
    assert!(door.recovery.as_ref().unwrap().open.is_none());
}

/// Calls precede state notifications on Pipe; the master can also arrive in the next read, during authentication.
#[test]
fn a_recovery_keeps_its_master_when_the_open_call_overtakes_the_notice() {
    use crate::surface::Link;
    use messages::api::{self as a, EnvelopeCall, EnvelopeNotify, Notify, commands, notify};
    for separate in [false, true] {
        let (parent, stream) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut parent = crate::surface::pipe(parent).unwrap();
        let mut door = Door { parent: Some(crate::surface::pipe(stream).unwrap()), generation: 7,
            recovery: Some(Recovery { phase: Phase::Detached, detaches: Vec::new(), open: None, master: None }), ..Default::default() };
        let notice = Notify::Ssh(notify::Ssh::Opened(a::SshOpened { route: 0, master: Some("/run/replacement/master".into()), ..Default::default() }));
        let (part, notify) = notice.id();
        let notice = Envelope::Notify(EnvelopeNotify { route: 0, part, notify, data: notice.encoded() });
        let call = Envelope::Call(EnvelopeCall { route: 0, call: 9, part: commands::SshOpen::PART, command: commands::SshOpen::ID,
            params: a::SshOpenParams { launcher: Some(Default::default()), ..Default::default() }.encoded() });
        if separate { parent.send(0, vec![call]).unwrap(); }
        else { parent.send(0, vec![notice.clone(), call]).unwrap(); }
        let step = |door: &mut Door| {
            let fds = door.descriptors().iter().map(|(fd,r,w)| (fd.host().unwrap(),*r,*w)).collect::<Vec<_>>();
            let ready = crate::io::wait_on(&fds, Some(1000));
            door.step(0, &ready)
        };
        let got = step(&mut door);
        assert!(got.is_empty(), "the parent's master must not go to the remote host");
        if separate {
            door.recovery.as_mut().unwrap().phase = Phase::Authenticating;
            parent.send(0, vec![notice]).unwrap();
            assert!(step(&mut door).is_empty());
        }
        let recovery = door.recovery.as_ref().unwrap();
        assert_eq!(recovery.master.as_deref(), Some("/run/replacement/master"));
        assert_eq!(recovery.open.as_ref().map(|p| (p.generation, p.call.call)), Some((7, 9)));
    }
}

/// Why its local's link ended is kept (a detached launcher that never ended left no trace of why its link to the
/// helper went): a local that hung up, as the door saw it.
#[test]
fn a_door_keeps_why_its_local_left() {
    let (parent, stream) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut door = Door { parent: Some(crate::surface::pipe(stream).unwrap()), generation: 3, ..Default::default() };
    drop(parent);
    let fds = door.descriptors().iter().map(|(fd,r,w)| (fd.host().unwrap(),*r,*w)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(1000));
    door.step(5, &ready);
    assert!(door.parent.is_none());
    assert_eq!(door.parted.as_deref(), Some("5 ms: local 3 hung up (end of its link)"));
}
