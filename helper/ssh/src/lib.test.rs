use crate::client as engine;
use crate::ssh::{OpenSsh, Transport};
use std::{future::Future, path::PathBuf, sync::Arc, task::{Context, Poll, Waker}, time::Duration};
#[path = "../../bin/src/ssh.contract.rs"]
mod contract;
use contract::*;

#[test]
fn app_authentication_options_do_not_read_identity_or_known_host_files() {
    use messages::api::{SshCredential, SshOpenParams, SshTransport, SshTransportSwift};
    let params = SshOpenParams {
        destination: "host".into(), server: None, payload: Vec::new(), pipe: Some(true),
        transport: SshTransport::Swift(SshTransportSwift {
            port: None, user: "user".into(), identity: b"/not-an-identity".to_vec(), known: b"/not-a-known-hosts-file".to_vec(),
            credentials: Some(vec![SshCredential::Password(Default::default()), SshCredential::KeyboardInteractive(Default::default())]),
        }),
        ..Default::default()
    };
    assert!(crate::transport::owned_with(crate::openssh_engine::engine(), &params, helper::ssh::Ask::default(), Arc::default(), 22).is_ok());
}

/// A private SSH server started only for these tests.
#[allow(dead_code)]
#[path = "fixture.rs"]
mod fixture;

#[test]
fn both_transports_use_private_loopback_ssh() {
    if fixture::isolated() { return; }
    let fixture = fixture::Server::new();
    duplex(&fixture.openssh());
    duplex(&fixture.in_process());
    diagnostics(&fixture.openssh());
    diagnostics(&fixture.in_process());
}

#[test]
fn cancelling_opening_drops_pending_questions_without_answering_them() {
    if fixture::isolated() { return; }
    use std::sync::{Mutex, atomic::{AtomicBool, Ordering}, mpsc};
    struct Pause<T> {
        value: Option<T>,
        state: Arc<Mutex<(bool, Option<Waker>)>>,
        entered: Option<mpsc::Sender<()>>,
        dropped: mpsc::Sender<()>,
        answered: Arc<AtomicBool>,
    }
    impl<T: Unpin> Future for Pause<T> {
        type Output = T;
        fn poll(self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
            let this = self.get_mut();
            let released = {
                let mut state = this.state.lock().unwrap();
                state.1 = Some(cx.waker().clone());
                state.0
            };
            if let Some(entered) = this.entered.take() { entered.send(()).unwrap(); }
            if released {
                this.answered.store(true, Ordering::Release);
                Poll::Ready(this.value.take().expect("question answered twice"))
            } else { Poll::Pending }
        }
    }
    impl<T> Drop for Pause<T> { fn drop(&mut self) { let _ = self.dropped.send(()); } }
    struct Trust(Mutex<Option<Pause<bool>>>);
    impl engine::SessionEvents for Trust {
        fn host_key(&self, _: engine::HostKey) -> engine::BoxFuture<bool> { Box::pin(self.0.lock().unwrap().take().expect("host key asked twice")) }
        fn disconnected(&self, _: engine::Code, _: String) {}
    }
    let fixture = fixture::Server::new();
    for key in [true, false] {
        let state = Arc::new(Mutex::new((false, None::<Waker>)));
        let answered = Arc::new(AtomicBool::new(false));
        let (enter, entered) = mpsc::channel();
        let (drop, dropped) = mpsc::channel();
        let transport = if key {
            let question = Pause { value: Some(true), state: state.clone(), entered: Some(enter), dropped: drop, answered: answered.clone() };
            crate::InProcess::new(fixture.options(), Arc::new(Trust(Mutex::new(Some(question)))), fixture.auth())
        } else {
            let question = Mutex::new(Some(Pause { value: Some(engine::AuthOutcome::Success), state: state.clone(), entered: Some(enter), dropped: drop, answered: answered.clone() }));
            crate::InProcess::new(fixture.options(), fixture.trust(), Arc::new(move |_| Box::pin(question.lock().unwrap().take().expect("authentication asked twice"))))
        };
        let mut opening = transport.exec("exec cat".into());
        assert!(opening.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        entered.recv().unwrap();
        std::mem::drop(opening);
        // Explicitly release the engine's task: no sleeps, deadline or scheduler-order assertion.
        let waker = { let mut state = state.lock().unwrap(); state.0 = true; state.1.take().unwrap() };
        waker.wake();
        dropped.recv().unwrap();
        assert!(!answered.load(Ordering::Acquire), "cancelled question was answered (host key: {key})");
    }
}

/// What a connection that failed before SSH says names the likely fix, as the app said it (upstream MobileTransport
/// ConnectFailureTests.testDescriptionsNameTheLikelyFix): Tailscale for its names (MagicDNS short and full) and its
/// 100.64.0.0/10 addresses, Local Network access for a LAN host (iOS answers "no route" when it is denied).
#[test]
fn a_failed_connection_names_the_likely_fix() {
    use engine::{Code, Failure};
    let text = |code, host: &str, port| crate::transport::explain(&Failure::new(code, "os text"), host, port);
    let lan = |host: &str| format!("Can’t reach {host} from this network. On the same Wi-Fi, allow Dispatch in Settings › Privacy & Security › Local Network.");
    let cases = [
        (Code::HostNotFound, "studio.tail3f.ts.net", 22, "Can’t find studio.tail3f.ts.net. Check the name, and that Tailscale is on.".to_string()),
        (Code::HostNotFound, "studio", 22, "Can’t find studio. Check the name, and that Tailscale is on.".into()),
        (Code::HostNotFound, "example.com", 22, "Can’t find example.com. Check the address.".into()),
        (Code::NoAnswer, "100.101.2.3", 22, "100.101.2.3 didn’t answer on port 22. Check that Tailscale is on and the host is awake.".into()),
        (Code::NoAnswer, "example.com", 22, "example.com didn’t answer on port 22. Check that it’s awake and reachable from this network.".into()),
        (Code::Unreachable, "192.168.1.5", 22, lan("192.168.1.5")),
        (Code::Unreachable, "10.0.0.2", 22, lan("10.0.0.2")),
        (Code::Unreachable, "172.20.1.1", 22, lan("172.20.1.1")),
        (Code::Unreachable, "studio.local", 22, lan("studio.local")),
        (Code::Unreachable, "203.0.113.9", 22, "Can’t reach 203.0.113.9 from this network.".into()),
        (Code::Unreachable, "studio", 22, "Can’t reach studio from this network. Check that Tailscale is on.".into()),
        (Code::ConnectionRefused, "example.com", 2222, "example.com refused the connection on port 2222. Check that SSH (Remote Login on a Mac) is on and the port is right.".into()),
        (Code::Network, "example.com", 22, "Network: os text".into()),
    ];
    let got: Vec<_> = cases.iter().map(|(code, host, port, _)| text(*code, host, *port)).collect();
    assert_eq!(got, cases.map(|(.., expected)| expected));
}

/// A server that offers nothing the engine accepts (too old for a safe connection, or no algorithm in common: the
/// Swift engine's `incompatibleServer`, code -16 over the C ABI) ends ssh.open as a refusal showing its sentence, which
/// the app does not retry; other protocol errors stay failures it retries (upstream 0.1.10 fadb9ce SSHDriverTests
/// testAnIncompatibleServerIsFinal).
#[test]
fn an_incompatible_server_is_a_refusal_with_its_sentence() {
    use engine::{Code, Failure};
    let sentence = "The server's SSH is too old for a safe connection (it offers chacha20-poly1305@openssh.com without strict key exchange); update the SSH server.";
    let incompatible = Failure::new(Code::from_raw(-16), sentence);
    assert_eq!((crate::transport::failed(incompatible.code), crate::transport::explain(&incompatible, "example.com", 22)),
        (std::io::ErrorKind::PermissionDenied, sentence.to_string()));
    assert_eq!(crate::transport::failed(Code::from_raw(-4)), std::io::ErrorKind::Other, "a protocol error is retried");
}

/// UDP to a host given by name needs the address its connection reached (mosh.md: UDP is core): the engine names it
/// (upstream's NetworkStream tries the resolver's addresses in order; the one that connected is the peer).
#[test]
fn a_session_to_a_host_name_says_which_address_it_reached() {
    if fixture::isolated() { return; }
    struct Wake(std::thread::Thread);
    impl std::task::Wake for Wake { fn wake(self: Arc<Self>) { self.0.unpark() } }
    let fixture = fixture::Server::new();
    let options = engine::ConnectOptions { host: "localhost".into(), ..fixture.options() };
    let mut connect = std::pin::pin!(engine::Session::connect(options, fixture.trust()));
    let waker = Waker::from(Arc::new(Wake(std::thread::current())));
    let session = loop {
        if let Poll::Ready(session) = connect.as_mut().poll(&mut Context::from_waker(&waker)) { break session.unwrap() }
        std::thread::park_timeout(Duration::from_secs(1));
    };
    assert_eq!(session.peer(), Some(std::net::SocketAddr::from(([127, 0, 0, 1], fixture.port))));
}

/// A host key that changed at a key re-exchange ends the connection's lease for good (`Exit::Refused`), saying why and
/// how to settle it, so the route's end says refused and the app does not reconnect on its own (upstream 
/// MobileTransport HostConnection `lossError`); any other end of the connection is an ordinary loss.
#[test]
fn a_host_key_changed_at_a_rekey_ends_the_lease_for_good() {
    struct Quiet;
    impl engine::SessionEvents for Quiet {
        fn host_key(&self, _: engine::HostKey) -> engine::BoxFuture<bool> { Box::pin(async { false }) }
        fn disconnected(&self, _: engine::Code, _: String) {}
    }
    use helper::ssh::Exit;
    for (code, exit, said) in [
        (engine::Code::HostKeyChanged, Exit::Refused, "The host key changed during the connection (the server presented a different host key at a key re-exchange). Connect again to check it against the trusted key."),
        (engine::Code::Closed, Exit::Lost, "the server presented a different host key at a key re-exchange"),
    ] {
        let (mut lease, events) = helper::ssh::Lease::new(|| {}, || Ok(())).unwrap();
        let ended = crate::transport::Ended { events: Arc::new(Quiet), lease: Arc::new(std::sync::Mutex::new(Some(events))) };
        engine::SessionEvents::disconnected(&ended, code, "the server presented a different host key at a key re-exchange".into());
        let state = lease.state().unwrap();
        assert_eq!((state.exit, String::from_utf8(state.stderr).unwrap()), (Some(exit), said.to_owned()));
    }
}

/// An exec runs on a connection of its own (transport.rs `exec`): when that connection ended for good (a host key
/// changed at a key re-exchange), the exec's channel ends refused, saying why, so a setup step on it is final (upstream
/// 5c2a590 SSHHostSessionDriver.establish, testAFinalEndWhileTheHelperStartsIsFinal); one whose connection only
/// closed is lost.
#[test]
fn an_exec_whose_connection_ended_for_good_ends_refused() {
    struct Quiet;
    impl engine::SessionEvents for Quiet {
        fn host_key(&self, _: engine::HostKey) -> engine::BoxFuture<bool> { Box::pin(async { false }) }
        fn disconnected(&self, _: engine::Code, _: String) {}
    }
    use helper::ssh::Exit;
    for (code, exit, said) in [
        (engine::Code::HostKeyChanged, Exit::Refused, "The host key changed during the connection (the server presented a different host key at a key re-exchange). Connect again to check it against the trusted key."),
        (engine::Code::Closed, Exit::Lost, ""),
    ] {
        let (mut lease, events) = helper::ssh::Lease::new(|| {}, || Ok(())).unwrap();
        let ended = Arc::new(std::sync::Mutex::new(None));
        let connection = crate::transport::Final { events: Arc::new(Quiet), ended: ended.clone() };
        engine::SessionEvents::disconnected(&connection, code, "the server presented a different host key at a key re-exchange".into());
        engine::ExecEvents::exited(&crate::transport::Events(events, ended), engine::Exit::Lost);
        let state = lease.state().unwrap();
        assert_eq!((state.exit, String::from_utf8(state.stderr).unwrap()), (Some(exit), said.to_owned()));
    }
}
