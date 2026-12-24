//! The clocked loop's routing against the independently captured surface exchange.
use super::*;

/// A reset closes the client's adapters, then builds the next ones while the closed ones still live: they stay the
/// physical owner's drain path if building fails, and go once the next ones exist (65326e4d "Retain the cleanup owner
/// when replacement construction fails"). A failed build leaves them to the reactor's end.
#[test]
fn reset_builds_before_disposing_and_keeps_the_closed_adapters_when_building_fails() {
    use std::sync::{Arc, atomic::{AtomicUsize,Ordering}};
    struct Held(Arc<AtomicUsize>);
    impl Part for Held {
        fn id(&self) -> u16 { 9 }
        #[cfg(feature = "local")]
        fn call(&mut self,_: u64,_: u16,_: &[u8],_: u64,_: &mut Out) { unreachable!() }
    }
    impl Drop for Held { fn drop(&mut self) { self.0.fetch_add(1,Ordering::SeqCst); } }
    let run = |fails: bool| {
        let dropped = Arc::new(AtomicUsize::new(0));
        let mut reactor = Reactor::new(vec![Box::new(Held(dropped.clone()))],Peer::Udp);
        let mut built = None;
        let mut factory = || -> io::Result<Vec<Box<dyn Part>>> {
            built = Some(dropped.load(Ordering::SeqCst));
            if fails { return Err(io::ErrorKind::PermissionDenied.into()) }
            Ok(vec![Box::new(Held(Arc::new(AtomicUsize::new(0))))])
        };
        let reset = reactor.reset(0,&mut factory).map_err(|e| e.kind());
        let after = dropped.load(Ordering::SeqCst);
        let ended = reactor.end(0);
        drop(reactor);
        (built, reset, after, ended, dropped.load(Ordering::SeqCst))
    };
    assert_eq!([run(false), run(true)], [(Some(0), Ok(()), 1, Vec::new(), 1), (Some(0), Err(io::ErrorKind::PermissionDenied), 0, Vec::new(), 1)]);
}

#[test]
fn transport_timeout_reaches_the_parts_state_machine() {
    struct Sending { note: state::Notify, resend: state::Resend }
    impl Part for Sending {
        fn id(&self) -> u16 { 4 }
        #[cfg(feature = "local")]
        fn call(&mut self, _: u64, _: u16, _: &[u8], _: u64, _: &mut Out) { unreachable!() }
        fn deadline(&self, _: u64) -> Option<u64> { self.resend.deadline() }
        fn step(&mut self, now: u64, _: &[(bool,bool)], out: &mut Out) -> io::Result<()> {
            out.timing.resend(&mut self.resend);
            self.resend.sent(&self.note, now);
            out.notify(0, &messages::api::Notify::Files(filestates::carry(self.note.clone())));
            Ok(())
        }
    }
    let bytes = crate::test_capture::surface();
    let note = state::State::new(1,&bytes).announce(7);
    let wanted = messages::api::Notify::Files(filestates::carry(note.clone()));
    let (part,notify) = wanted.id();
    let mut reactor = Reactor::new(vec![Box::new(Sending { note, resend: Default::default() })], Peer::Udp);
    reactor.network(Some(75),None);
    reactor.descriptors();
    let output = reactor.step(100,vec![],&[],|_|usize::MAX).unwrap();
    assert_eq!((output,reactor.deadline(100)), (vec![Envelope::Notify(messages::api::EnvelopeNotify { route:0,part,notify,data:wanted.encoded() })],Some(175)));
    reactor.end(100);
}

#[test]
fn unopened_route_retains_its_whole_recorded_answer() {
    let mut reactor = Reactor::new(Vec::new(), Peer::App);
    assert_eq!(reactor.descriptors(), []);
    assert_eq!(reactor.deadline(700), None);
    let input = Envelope::Call(messages::api::EnvelopeCall { route: 7, call: 130, part: 99, command: 0, params: Vec::new() });
    let output = reactor.step(700, vec![input], &[], |_| usize::MAX).unwrap();
    assert!(matches!(&output[..], [Envelope::Result(r)] if r.route == 7 && r.call == 130 && matches!(&r.outcome, messages::api::Outcome::Error(why) if why.contains("route 7"))));
    assert_eq!(reactor.end(700), []);
}
