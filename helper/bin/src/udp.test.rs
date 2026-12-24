//! The lanes over a way, datagram by datagram, some lost on purpose: what the spec lets go is let go, what must not
//! stall does not, and what waits goes by class.
use super::*;
use super::bind::{range as bind, ports, listen};
use messages::api::{Call, EnvelopeCall};
use ssp::transport::Role;
use crate::udp::key::Key;

/// The readiness of `stream`'s socket once what was sent to it arrived (at most 5 s): loopback delivers a datagram a
/// moment after its send on Darwin, not during it as Linux does, so a receive right after a send can find nothing yet.
fn arrived(stream: &Stream) -> Vec<(bool, bool)> {
    let fds = stream.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect::<Vec<_>>();
    let ready = crate::io::wait_on(&fds, Some(5000));
    assert!(ready.iter().any(|(read, _)| *read), "the datagram arrives");
    ready
}

fn opens() -> Vec<Envelope> {
    (1..=2).map(|object| {
        let command = messages::api::commands::PtyOpen::command(messages::api::PtyOpenParams { object, pane: object as u16, ..Default::default() });
        let (part, id) = command.id();
        Envelope::Call(EnvelopeCall { route: 0, call: u64::from(object), part, command: id, params: command.encoded() })
    }).collect()
}

/// A missing command for A cannot delay B; A's later command remains behind its own hole.
#[test]
fn a_lost_pty_command_does_not_stall_another_pty() {
    let (mut viewer, mut server) = pair();
    let calls = opens();
    viewer.push(calls[0].clone());
    assert_eq!(carry(&mut viewer, &mut server, 100, &|_| false), vec![]);
    let mut later = calls[0].clone();
    if let Envelope::Call(c) = &mut later { c.call += 100; }
    viewer.push(later.clone());
    viewer.push(calls[1].clone());
    assert_eq!(carry(&mut viewer, &mut server, 101, &|_| true), vec![calls[1].clone()]);
    assert_eq!(run(&mut viewer, &mut server, 150, 10_000), (vec![], vec![calls[0].clone(), later]));
}

/// Responses inherit their calls' object, and cancels stay behind the calls they cancel.
#[test]
fn results_and_cancels_follow_their_pty_without_blocking_others() {
    use messages::api::{EnvelopeCancel, EnvelopeResult, Outcome};
    let (mut viewer, mut server) = pair();
    let calls = opens();
    let ids: Vec<_> = calls.iter().map(|e| if let Envelope::Call(c) = e { c.call } else { unreachable!() }).collect();
    for e in &calls { viewer.push(e.clone()); }
    assert_eq!(carry(&mut viewer, &mut server, 100, &|_| true), calls);
    let replies: Vec<_> = ids.iter().map(|&call| Envelope::Result(EnvelopeResult { route: 0, call, outcome: Outcome::Ok(vec![]) })).collect();
    server.push(replies[0].clone());
    assert_eq!(carry(&mut server, &mut viewer, 101, &|_| false), vec![]);
    server.push(replies[1].clone());
    assert_eq!(carry(&mut server, &mut viewer, 102, &|_| true), vec![replies[1].clone()]);
    assert_eq!(run(&mut viewer, &mut server, 150, 10_000), (vec![replies[0].clone()], vec![]));

    let (mut viewer, mut server) = pair();
    viewer.push(calls[0].clone());
    carry(&mut viewer, &mut server, 100, &|_| false);
    let cancel = Envelope::Cancel(EnvelopeCancel { route: 0, call: ids[0] });
    viewer.push(cancel.clone());
    viewer.push(calls[1].clone());
    assert_eq!(carry(&mut viewer, &mut server, 101, &|_| true), vec![calls[1].clone()]);
    assert_eq!(run(&mut viewer, &mut server, 150, 10_000), (vec![], vec![calls[0].clone(), cancel]));
}

/// The same object number on different routes is a different ordered stream.
#[test]
fn routes_do_not_share_an_object_stream() {
    let (mut viewer, mut server) = pair();
    let a = opens().remove(0);
    let mut b = a.clone();
    if let Envelope::Call(c) = &mut b { c.route = 1; }
    viewer.push(a.clone());
    carry(&mut viewer, &mut server, 100, &|_| false);
    viewer.push(b.clone());
    assert_eq!(carry(&mut viewer, &mut server, 101, &|_| true), vec![b]);
    assert_eq!(run(&mut viewer, &mut server, 150, 10_000), (vec![], vec![a]));
}

#[test]
fn parts_do_not_share_an_object_number_space() {
    let (mut viewer, mut server) = pair();
    let mut a = opens().remove(0);
    let command = messages::api::commands::MuxOpen::command(messages::api::MuxOpenParams { object: 9, key: messages::api::MuxKey::Backends, ..Default::default() });
    let b = Envelope::Call(EnvelopeCall { route: 0, call: 99, part: command.id().0, command: command.id().1, params: command.encoded() });
    let (Envelope::Call(pty), Envelope::Call(mux)) = (&mut a, &b) else { unreachable!() };
    let mut params = messages::api::PtyOpenParams::decode(&pty.params).unwrap();
    params.object = messages::api::Command::object(mux.part, mux.command, &mux.params).unwrap();
    pty.params = params.encoded();
    viewer.push(a.clone());
    carry(&mut viewer, &mut server, 100, &|_| false);
    viewer.push(b.clone());
    assert_eq!(carry(&mut viewer, &mut server, 101, &|_| true), vec![b]);
    assert_eq!(run(&mut viewer, &mut server, 150, 10_000), (vec![], vec![a]));
}

#[test]
fn files_wait_for_the_pace_while_a_command_still_goes() {
    let (mut viewer, mut server) = pair();
    let data: Vec<u8> = (0..32u32).flat_map(|n| messages::sha256::hash(&n.to_le_bytes())).collect();
    let files: Vec<_> = (0..200).map(|_| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: data.clone() })).collect();
    for file in &files { viewer.push(file.clone()) }
    let got = carry(&mut viewer, &mut server, 100, &|_| true);
    assert_eq!(got, files[..got.len()]);
    assert!(got.len() < files.len(), "file data must wait for acknowledged delivery");
    assert_eq!(viewer.datagrams(100).unwrap(), Vec::<Vec<u8>>::new());
    viewer.push(command(1));
    assert_eq!(carry(&mut viewer, &mut server, 100, &|_| true), vec![command(1)]);
}

#[test]
fn output_budget_tracks_the_udp_queue_and_send_slot() {
    let (mut viewer, _server) = pair();
    let initial = viewer.budget(100, Class::Files);
    assert!(initial > 0 && initial < viewer.way.budget());
    let file = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![2; 97] });
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| file.write(out));
    viewer.push(file);
    assert_eq!((viewer.budget(100, Class::Keys), viewer.budget(100, Class::Files)), (initial, initial - bytes.len()));
    viewer.datagrams(100).unwrap();
    let at = viewer.way.when(class::FILES).unwrap();
    assert_eq!(viewer.budget(at, Class::Files), initial);
    if at > 100 { assert_eq!(viewer.budget(at - 1, Class::Files), 0); }
}

/// A viewer's lanes and a server's, sharing a key, the viewer's first datagram heard and answered.
fn pair() -> (Lanes, Lanes) {
    let key = Key([7; 16]);
    let mut viewer = Lanes::new(Way::udp(key, Role::Client, crate::udp::conn::VIEWER, Some(1)).unwrap(), true);
    let mut server = Lanes::new(Way::udp(key, Role::Server, crate::udp::conn::CONFIG, None).unwrap(), false);
    carry(&mut viewer, &mut server, 0, &|_| true);
    carry(&mut server, &mut viewer, 30, &|_| true);
    assert!(viewer.heard().is_some());
    (viewer, server)
}

#[test]
fn a_new_epoch_replaces_old_streams_and_pending_output() {
    use messages::api::{EnvelopeResult, Outcome};
    let (mut first, mut server) = pair();
    let call = opens().remove(0);
    first.push(call.clone());
    assert_eq!(carry(&mut first, &mut server, 100, &|_| true), vec![call.clone()]);
    let Envelope::Call(c) = &call else { unreachable!() };
    server.push(Envelope::Result(EnvelopeResult { route:c.route,call:c.call,outcome:Outcome::Error("old client".into()) }));
    carry(&mut server, &mut first, 101, &|_| false);
    let mut next = Lanes::new(Way::udp(Key([7;16]),Role::Client,conn::VIEWER,Some(2)).unwrap(),true);
    next.push(call.clone());
    assert_eq!(carry(&mut next, &mut server, 102, &|_| true), vec![call.clone()]);
    let reply = Envelope::Result(EnvelopeResult { route:c.route,call:c.call,outcome:Outcome::Ok(Vec::new()) });
    server.push(reply.clone());
    assert_eq!(run(&mut next, &mut server, 150, 10_000), (vec![reply],vec![]));
}

/// The datagrams `from` sends at `now`, the `keep` ones (by index) opened by `to`: the envelopes they completed.
fn carry(from: &mut Lanes, to: &mut Lanes, now: u64, keep: &dyn Fn(usize) -> bool) -> Vec<Envelope> {
    let datagrams = from.datagrams(now).unwrap();
    datagrams.iter().enumerate().filter(|(i, _)| keep(*i)).flat_map(|(_, d)| to.open(now, d).unwrap().0).collect()
}

/// Both ways, every 50 ms from `from` to `to`, nothing lost: what each side got.
fn run(viewer: &mut Lanes, server: &mut Lanes, from: u64, to: u64) -> (Vec<Envelope>, Vec<Envelope>) {
    let (mut at_viewer, mut at_server) = (Vec::new(), Vec::new());
    for now in (from..to).step_by(50) {
        at_server.extend(carry(viewer, server, now, &|_| true));
        at_viewer.extend(carry(server, viewer, now + 10, &|_| true));
    }
    (at_viewer, at_server)
}

/// A pty's state notification of `object` (its bytes are the pty part's; the lanes read none of them).
fn chunk(object: u8) -> Envelope {
    Envelope::Notify(EnvelopeNotify { route: 0, part: commands::PtyOpen::PART, notify: 2, data: vec![object; 900] })
}

/// A command (an ssh part's call, any bytes).
fn command(call: u64) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 0, call, part: 8, command: 1, params: vec![call as u8] })
}

/// A pane's piece of a screen for `object`: its root (the start of a screen), or chunk `index` of 900 bytes that do
/// not compress (a datagram carries about one).
fn piece_of(object: u32, index: Option<u32>) -> Envelope {
    let data: Vec<u8> = (0..29u32).flat_map(|n| messages::sha256::hash(format!("{object}/{index:?}/{n}").as_bytes())).take(900).collect();
    let notify = Notify::Pty(match index {
        None => notify::Pty::Root(messages::api::StateRoot { object, version: 1, count: 1, root: data[..8].to_vec() }),
        Some(index) => notify::Pty::Chunk(messages::api::StateChunk { object, index: index.into(), data }),
    });
    let (part, id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })
}

/// A flood of screens goes only as the window allows (none waits at the path's bottleneck); a command still goes.
#[test]
fn a_flood_of_screens_waits_for_the_window_while_a_command_goes() {
    let (mut viewer, mut server) = pair();
    let pieces: Vec<_> = (0..50u32).map(|n| piece_of(3, Some(n))).collect();
    for piece in &pieces { server.push(piece.clone()); }
    let first = carry(&mut server, &mut viewer, 100, &|_| true);
    // A screen's few datagrams go at once (flight.rs `SCREEN`: ten of 1200 bytes, about thirteen of these), the rest wait.
    assert!(!first.is_empty() && first.len() <= 14, "pieces beyond the window waited: {}", first.len());
    assert_eq!(carry(&mut server, &mut viewer, 101, &|_| true), vec![]);
    server.push(command(1));
    assert_eq!(carry(&mut server, &mut viewer, 102, &|_| true), vec![command(1)]);
    // Acks make room: what waited goes, in order.
    let (rest, _) = run(&mut viewer, &mut server, 150, 60_000);
    assert_eq!([first, rest].concat(), pieces);
}

/// A pane's next screen waits while its last one has pieces to go, and once it made `BURST` within half a round trip
/// (mosh's frame interval, 20 to 250 ms) until the oldest of them is that old: a pane makes the newest one then, never
/// a backlog. A key's echo, or a newline and a command's output, go at once. Another pane is not held.
#[test]
fn a_pane_is_busy_while_its_screen_waits_or_after_a_burst() {
    let (mut viewer, mut server) = pair();
    let pane = screen(0, 7);
    server.queue.now = 100;
    server.push(piece_of(7, None));
    for n in 0..20u32 { server.push(piece_of(7, Some(n))); }
    assert_eq!(server.busy(), [pane.clone()].into());
    run(&mut viewer, &mut server, 150, 60_000);
    assert_eq!(server.queue.len(), 0);
    assert!(server.busy().is_empty(), "nothing waits and its last screen is long gone");
    let wait = server.interval();
    for n in 0..BURST as u64 {
        server.queue.now = 60_000 + n;
        assert!(server.busy().is_empty(), "screen {n} of a burst goes at once");
        server.push(piece_of(7, None));
        server.datagrams(60_000 + n).unwrap();
    }
    assert_eq!(server.busy(), [pane.clone()].into());
    assert_eq!(server.deadline(60_000 + BURST as u64).map(|at| at <= 60_000 + wait), Some(true));
    server.datagrams(60_000 + wait).unwrap();
    assert!(server.busy().is_empty());
    assert_eq!((interval(None), interval(Some(10.0)), interval(Some(100.0)), interval(Some(600.0))), (100, 20, 50, 250));
}

/// A keystroke's screens (its echo; an Enter's newline, output and prompt) go at once even when the pane's burst is
/// spent (`PASSES`), so an echo never waits for a flood's next turn; then the hold is back.
#[test]
fn a_keystroke_lets_its_screens_pass_the_hold() {
    let (mut viewer, mut server) = pair();
    let pane = screen(0, 7);
    for n in 0..BURST as u64 {
        server.queue.now = 1000 + n;
        server.push(piece_of(7, None));
        server.datagrams(1000 + n).unwrap();
    }
    assert_eq!(server.busy(), [pane.clone()].into());
    let key = Envelope::Call(EnvelopeCall { route: 0, call: 9, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![1] });
    viewer.push(key.clone());
    assert_eq!(carry(&mut viewer, &mut server, 1010, &|_| true), vec![key]);
    for n in 0..PASSES as u64 {
        server.datagrams(1010 + n).unwrap();
        assert!(server.busy().is_empty(), "screen {n} the keystroke caused goes at once");
        server.push(piece_of(7, None));
    }
    server.datagrams(1010 + PASSES as u64).unwrap();
    assert_eq!(server.busy(), [pane].into(), "its passes spent, the hold is back");
}

/// A state notification lost on the way delays neither a command nor another object's, and is never sent again.
#[test]
fn a_lost_chunk_stalls_nothing_and_is_not_resent() {
    let (mut viewer, mut server) = pair();
    server.push(chunk(b'a'));
    assert_eq!(carry(&mut server, &mut viewer, 100, &|_| false), vec![]);
    viewer.push(command(1));
    server.push(chunk(b'b'));
    assert_eq!(carry(&mut viewer, &mut server, 150, &|_| true), vec![command(1)]);
    assert_eq!(carry(&mut server, &mut viewer, 160, &|_| true), vec![chunk(b'b')]);
    // Acks, probes and copies for a while: nothing more on either side.
    assert_eq!(run(&mut viewer, &mut server, 200, 10_000), (vec![], vec![]));
}

/// A command lost on the way is sent again and comes before the one after it (strict order), while state goes on
/// meanwhile.
#[test]
fn a_lost_command_comes_again_in_order() {
    let (mut viewer, mut server) = pair();
    viewer.push(command(1));
    assert_eq!(carry(&mut viewer, &mut server, 100, &|_| false), vec![]);
    viewer.push(command(2));
    server.push(chunk(b'c'));
    assert_eq!(carry(&mut server, &mut viewer, 110, &|_| true), vec![chunk(b'c')]);
    let (at_viewer, at_server) = run(&mut viewer, &mut server, 150, 10_000);
    assert_eq!((at_viewer, at_server), (vec![], vec![command(1), command(2)]));
}

/// A bye ends the other side.
#[test]
fn a_bye_ends_the_other_side() {
    let (mut viewer, mut server) = pair();
    let bye = viewer.bye(100).unwrap();
    assert_eq!((server.open(100, &bye).unwrap().0, server.ended), (vec![], true));
}

#[test]
fn a_lost_bye_is_retried_until_the_peer_ends() {
    let (mut viewer, mut server) = pair();
    let _lost = viewer.bye(100).unwrap();
    assert_eq!(run(&mut viewer,&mut server,150,10_000),(vec![],vec![]));
    assert_eq!((viewer.ended,server.ended),(true,true));
}

#[test]
fn a_bye_is_not_replaced_by_an_mtu_probe() {
    let (mut viewer, mut server) = pair();
    viewer.way.discover(65_507);
    let bye = viewer.bye(100).unwrap();
    assert_eq!((server.open(100,&bye).unwrap().0,server.ended),(vec![],true));
}

#[cfg(feature = "local")]
#[test]
fn discovery_is_closed_before_the_server_backend_ends() {
    use std::os::unix::net::{UnixListener,UnixStream};
    let path = std::env::temp_dir().join(format!("udp-close-{}.sock",std::process::id()));
    let (_directory,address) = crate::surface::socket(&path).unwrap();
    let listener = UnixListener::bind(&address).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let at = socket.local_addr().unwrap();
    let key = Key([7;16]);
    let way = Way::udp(key,Role::Server,conn::CONFIG,None).unwrap();
    let mut server = crate::host::Server::new(Stream::server(socket,way).unwrap(),Some(listener),at.port(),key,None).unwrap();
    // A server with discovery takes only an epoch its discovery issued (udp.open): the viewer's, 1, as udp.open answers it.
    let mut client = UnixStream::connect(&address).unwrap();
    let mut request = Vec::new();
    messages::wire::sized(&mut request,|out| Envelope::Call(EnvelopeCall { route:0,call:1,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,params:messages::api::UdpOpenParams { client: None, ..Default::default() }.encoded() }).write(out));
    std::io::Write::write_all(&mut client,&request).unwrap();
    let mut answer = Vec::new();
    for now in 0..50 {
        let ready = crate::io::wait_on(&server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(),Some(100));
        server.receive(now,&ready).unwrap();
        client.set_nonblocking(true).unwrap();
        let mut bytes = [0;4096];
        if let Ok(n) = std::io::Read::read(&mut client,&mut bytes) { answer.extend_from_slice(&bytes[..n]); }
        if let Some(Envelope::Result(r)) = crate::surface::envelopes(&mut answer).unwrap().pop() {
            let messages::api::Outcome::Ok(bytes) = r.outcome else { panic!("udp.open answered {:?}", r.outcome) };
            assert_eq!(commands::UdpOpen::read_result(&bytes).unwrap().epoch, Some(1));
            break;
        }
    }
    let mut viewer = Lanes::new(Way::udp(key,Role::Client,conn::VIEWER,Some(1)).unwrap(),true);
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.send_to(&viewer.bye(100).unwrap(),at).unwrap();
    let ready = crate::io::wait_on(&server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(),Some(1000));
    let observed = (server.receive(100,&ready).unwrap(),UnixStream::connect(&address).err().map(|e|e.kind()));
    drop(server);
    std::fs::remove_file(path).unwrap();
    assert_eq!(observed,(None,Some(io::ErrorKind::ConnectionRefused)));
}

/// A notification too large for a datagram arrives whole even if the following notification overtakes it.
#[test]
fn an_oversized_notify_is_reassembled_independently() {
    let (mut viewer, mut server) = pair();
    let data = (0..2000u32).flat_map(|i| messages::sha256::hash(&i.to_le_bytes())[..2].to_vec()).collect();
    let large = Envelope::Notify(EnvelopeNotify { route: 0, part: 7, notify: 1, data });
    let small = Envelope::Notify(EnvelopeNotify { route: 0, part: 7, notify: 1, data: vec![1; 10] });
    server.push(large.clone());
    server.push(small.clone());
    let (at_viewer, _) = run(&mut viewer, &mut server, 100, 2000);
    assert!(at_viewer.contains(&large) && at_viewer.contains(&small), "both arrive: {}", at_viewer.len());
}

/// A pty open of `object` on route 0 (its own ordered stream: one per object).
fn open_of(object: u32) -> Envelope {
    let command = messages::api::commands::PtyOpen::command(messages::api::PtyOpenParams { object, pane: 1, ..Default::default() });
    let (part, id) = command.id();
    Envelope::Call(EnvelopeCall { route: 0, call: u64::from(object), part, command: id, params: command.encoded() })
}

/// Every app open is a new object and a new ordered stream (the 65,537th aborted the helper). Streams whose bytes
/// were all acknowledged retire once the numbers run out, and a late copy of a retired stream's datagram is never read
/// as the bytes of the scope that took its number.
#[test]
fn ordered_stream_numbers_retire_and_never_take_an_old_datagram() {
    let (mut viewer, mut server) = pair();
    let mut now = 100;
    viewer.push(open_of(1));
    let first = viewer.datagrams(now).unwrap();
    let delivered: Vec<Envelope> = first.iter().flat_map(|d| server.open(now, d).unwrap().0).collect();
    assert_eq!(delivered, vec![open_of(1)]);
    let mut got = 1;
    for batch in 0..16u32 {
        for object in (batch * 4096 + 2)..=(batch * 4096 + 4097) { viewer.push(open_of(object)); }
        for _ in 0..400 {
            got += run(&mut viewer, &mut server, now, now + 50).1.len();
            now += 50;
            if got as u32 == batch * 4096 + 4097 { break }
        }
        assert_eq!(got as u32, batch * 4096 + 4097, "batch {batch} arrived");
    }
    run(&mut viewer, &mut server, now, now + 200);
    now += 200;
    // Past every stream number: the next scope takes a retired one (the first's: all of its bytes acknowledged).
    let next = 16 * 4096 + 2;
    viewer.push(open_of(next));
    let held = viewer.datagrams(now).unwrap();
    assert!(!held.is_empty());
    let late: Vec<Envelope> = first.iter().flat_map(|d| server.open(now, d).unwrap().0).collect();
    assert_eq!(late, vec![], "an old stream's late datagram is a duplicate");
    let arrived: Vec<Envelope> = held.iter().flat_map(|d| server.open(now, d).unwrap().0).collect();
    assert_eq!(arrived, vec![open_of(next)]);
}

/// A keystroke pushed after a long run of files goes in the first datagram, before them: each datagram is filled the
/// ordered lane first, then the once lane the highest class first.
#[test]
fn a_keystroke_overtakes_waiting_files() {
    let (mut viewer, mut server) = pair();
    let files: Vec<Envelope> = (0..40).map(|i| Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: vec![i; 900] })).collect();
    files.iter().for_each(|file| viewer.push(file.clone()));
    let key = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![1] });
    viewer.push(key.clone());
    let got = carry(&mut viewer, &mut server, 100, &|_| true);
    let expected: Vec<Envelope> = std::iter::once(key).chain(files[..got.len() - 1].iter().cloned()).collect();
    assert_eq!(got, expected);
}

#[test]
fn port_ranges_and_address_families_follow_the_native_options() {
    let ranges = [("60000", Some((60000,60000))), ("60000:61000", Some((60000,61000))), ("65535", Some((65535,65535))), ("0", None), ("61000:60000", None), ("60000:65536", None), ("", None), ("60000:61000:62000", None)];
    let got = ranges.iter().map(|(text,_)| ports(text).ok().map(|p| (*p.start(),*p.end()))).collect::<Vec<_>>();
    assert_eq!(got, ranges.iter().map(|(_,expected)| *expected).collect::<Vec<_>>());
    let addresses = [("127.0.0.1","127.0.0.1"), ("::1","::1"), ("192.0.2.1","0.0.0.0"), ("2001:db8::1","::")];
    assert_eq!(addresses.iter().map(|(ip,_)| listen(ip.parse().unwrap())).collect::<Vec<_>>(), addresses.iter().map(|(_,ip)| ip.parse::<std::net::IpAddr>().unwrap()).collect::<Vec<_>>());
}

#[test]
fn socket_bind_respects_its_address_range_and_existing_owners() {
    let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    let held = UdpSocket::bind((ip,0)).unwrap();
    let port = held.local_addr().unwrap().port();
    assert_eq!(bind(ip,port..=port).map(|_| ()).map_err(|e| e.kind()), Err(io::ErrorKind::AddrInUse));
    let socket = bind(ip,[port,0]).unwrap();
    let address = socket.local_addr().unwrap();
    assert_eq!((address.ip(),address.port() != 0 && address.port() != port), (ip,true));
}

#[test]
fn an_unconfirmed_owner_closes_while_a_failed_network_attempt_retains_the_server() {
    use std::{os::{fd::AsRawFd,unix::net::UnixStream},sync::atomic::{AtomicBool,Ordering}};
    use messages::api::{EnvelopeResult,Outcome,UdpServer};
    let mut observed = Vec::new();
    for owner in [false,true] {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let (control,_peer) = UnixStream::pair().unwrap();
        let mut control = crate::surface::pipe(control).unwrap();
        let mut attempt = crate::relay::Trying::new(&mut control,0,0,None,Ok(std::net::Ipv4Addr::LOCALHOST.into()),None).unwrap().unwrap();
        let at = UdpServer { port:socket.local_addr().unwrap().port(),key:vec![7;16],epoch:Some(1) };
        let mut bytes = Vec::new();
        commands::UdpOpen::write_result(&at,&mut bytes);
        attempt.answer(&EnvelopeResult { route:0,call:0,outcome:Outcome::Ok(bytes) },0);
        attempt.step(0,&[]);
        let stop = AtomicBool::new(false);
        let (ready,heard) = std::sync::mpsc::channel();
        observed.push(std::thread::scope(|scope| {
            // The worker owns `ready`: a worker that fails drops it, and the wait below fails instead of hanging.
            let (socket,stop) = (&socket,&stop);
            let worker = scope.spawn(move || {
                let mut server = Lanes::new(Way::udp(Key([7;16]),Role::Server,conn::CONFIG,None).unwrap(),false);
                let mut buffer = vec![0;65536];
                // The socket does not block: the Hello may still be on its way.
                crate::io::wait(&[(socket.as_raw_fd(),false)],Some(5000));
                let (size,_) = socket.recv_from(&mut buffer).expect("the attempt's Hello within 5 s");
                server.open(0,&buffer[..size]).unwrap();
                assert_eq!((server.heard(),server.ended),(Some(0),false));
                // Authenticate Hello, but send no reply before the owner's decision.
                ready.send(()).unwrap();
                for _ in 0.. {
                    match socket.recv_from(&mut buffer) {
                        Ok((size,peer)) => {
                            server.open(100,&buffer[..size]).unwrap();
                            if server.ended {
                                if let Some(reply) = server.bye(100) { socket.send_to(&reply,peer).unwrap(); }
                                return true;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            if stop.load(Ordering::Acquire) { return false; }
                            crate::io::wait(&[(socket.as_raw_fd(),false)],Some(20));
                        }
                        Err(e) => panic!("server: {e}"),
                    }
                }
                unreachable!()
            });
            heard.recv().expect("the server worker heard the Hello");
            if owner { attempt.end(&mut control,100).unwrap(); }
            else { let _ = attempt.settle(&mut control,60_000); }
            stop.store(true,Ordering::Release);
            worker.join().unwrap()
        }));
    }
    assert_eq!(observed,vec![false,true]);
}

#[test]
fn unauthenticated_and_old_epoch_datagrams_leave_the_session_and_peer_unchanged() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let mut server = Stream::server(socket,Way::udp(Key([7;16]),Role::Server,conn::CONFIG,None).unwrap()).unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut rejected = Vec::new();
    for epoch in [1,2,u64::MAX] {
        let mut other = Lanes::new(Way::udp(Key([8;16]),Role::Client,conn::VIEWER,Some(epoch)).unwrap(),true);
        rejected.push(other.bye(100).unwrap());
    }
    let mut corrupt = Lanes::new(Way::udp(Key([7;16]),Role::Client,conn::VIEWER,Some(3)).unwrap(),true).bye(100).unwrap();
    *corrupt.last_mut().unwrap() ^= 1;
    rejected.push(corrupt);
    let snapshot = |s: &Stream| (s.lanes.way.conn().map(|c|c.epoch()),s.link.peer(),s.heard(),s.lanes.way.conn().map(|c|c.report()),
        (s.lanes.scopes.clone(),s.lanes.calls.clone(),s.lanes.inc.len(),s.lanes.out.len(),s.lanes.pending(),s.lanes.queue.len(),s.lanes.restart,s.lanes.ended));
    let first = opens().remove(0);
    let mut current = None;
    let mut old = None;
    for epoch in 0..=2 {
        if epoch > 0 {
            let mut next = Lanes::new(Way::udp(Key([7;16]),Role::Client,conn::VIEWER,Some(epoch)).unwrap(),true);
            next.push(first.clone());
            for packet in next.datagrams(100).unwrap() { client.send_to(&packet,address).unwrap(); }
            assert_eq!(server.receive(100,&arrived(&server)).unwrap(),Some(vec![first.clone()]));
            if epoch == 1 { old = Some(next.bye(100).unwrap()); }
            else { current = Some(next); }
        }
        if epoch == 2 { rejected.push(old.take().unwrap()); }
        for packet in &rejected {
            let before = snapshot(&server);
            stranger.send_to(packet,address).unwrap();
            let got = server.receive(100,&arrived(&server)).unwrap();
            assert_eq!((got,snapshot(&server)),(Some(Vec::new()),before));
        }
    }
    let mut second = first;
    if let Envelope::Call(call) = &mut second { call.call += 100; }
    let mut current = current.unwrap();
    current.push(second.clone());
    for packet in current.datagrams(100).unwrap() { client.send_to(&packet,address).unwrap(); }
    assert_eq!(server.receive(100,&arrived(&server)).unwrap(),Some(vec![second]));
}

/// A recorded UDP server (its socket and discovery kept on the reactor's tape, tape.rs) runs again on what it read, with
/// no socket: the same envelopes come out of the same datagrams and the same discovery request, every datagram it writes
/// is the recorded one, and one it writes otherwise is a divergence naming its record (spec "Replays": the raw
/// datagrams, not only the frames, so packet loss can be replayed).
#[cfg(feature = "capture")]
#[test]
fn a_recorded_udp_server_replays_on_its_datagrams() {
    use std::os::unix::net::{UnixListener,UnixStream};
    use crate::surface::Link as _;
    let path = std::env::temp_dir().join(format!("udp-tape-{}.sock",std::process::id()));
    let (_directory,address) = crate::surface::socket(&path).unwrap();
    let listener = UnixListener::bind(&address).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let at = socket.local_addr().unwrap();
    let key = Key([7;16]);
    let mut server = crate::host::Server::new(Stream::server(socket,Way::udp(key,Role::Server,conn::CONFIG,None).unwrap()).unwrap(),Some(listener),at.port(),key,None).unwrap();
    let tape = crate::tape::Tape::record();
    server.taped(&tape,&crate::io::Inputs::new(tape.clone())).unwrap();
    let mut client = UnixStream::connect(&address).unwrap();
    let mut request = Vec::new();
    messages::wire::sized(&mut request,|out| Envelope::Call(EnvelopeCall { route:0,call:1,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,params:messages::api::UdpOpenParams { client: None, ..Default::default() }.encoded() }).write(out));
    std::io::Write::write_all(&mut client,&request).unwrap();
    let mut viewer = Lanes::new(Way::udp(key,Role::Client,conn::VIEWER,Some(1)).unwrap(),true);
    opens().into_iter().for_each(|envelope| viewer.push(envelope));
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_nonblocking(true).unwrap();
    // Each pass: what the viewer sent arrives, the server answers with what came; its readiness and clock kept, and
    // where the rows of its answers start (a receive sends too: its acknowledgements).
    let (mut passes,mut came,mut rows,mut answers) = (Vec::new(),Vec::new(),Vec::new(),Vec::new());
    // The viewer sends once udp.open answered, as a real one learns its epoch from that answer: a server with discovery
    // takes only an epoch its discovery issued (udp/way.rs), and before that answer epoch 1 is not one yet. These
    // passes (the discovery request read and answered) are the recording's too.
    client.set_nonblocking(true).unwrap();
    let mut answer = Vec::new();
    for now in (0..100).step_by(10) {
        let ready = crate::io::wait_on(&server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(),Some(100));
        let got = server.receive(now,&ready).unwrap().unwrap();
        rows.extend(tape.take());
        answers.push(rows.len());
        server.send(now,got.clone()).unwrap();
        rows.extend(tape.take());
        passes.push((now,ready));
        came.push(got);
        let mut bytes = [0;4096];
        if let Ok(n) = std::io::Read::read(&mut client,&mut bytes) { answer.extend_from_slice(&bytes[..n]); }
        if let Some(Envelope::Result(r)) = crate::surface::envelopes(&mut answer).unwrap().pop() {
            let messages::api::Outcome::Ok(bytes) = r.outcome else { panic!("udp.open answered {:?}", r.outcome) };
            assert_eq!(commands::UdpOpen::read_result(&bytes).unwrap().epoch, Some(1));
            break;
        }
    }
    for now in (100..500).step_by(50) {
        for datagram in viewer.datagrams(now).unwrap() { peer.send_to(&datagram,at).unwrap(); }
        let ready = crate::io::wait_on(&server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(),Some(200));
        let got = server.receive(now,&ready).unwrap().unwrap();
        rows.extend(tape.take());
        answers.push(rows.len());
        server.send(now,got.clone()).unwrap();
        rows.extend(tape.take());
        let mut bytes = [0;65536];
        for _ in 0..64 { let Ok((n,_)) = peer.recv_from(&mut bytes) else { break }; viewer.open(now,&bytes[..n]).unwrap(); }
        passes.push((now,ready));
        came.push(got);
    }
    drop(server);
    std::fs::remove_file(path).unwrap();
    let first = answers.iter().find_map(|&at| rows[at..].iter().position(|row: &captures::trace::Record| row.section == "link" && row.op == "send").map(|i| at + i)).unwrap();
    let rows: Vec<_> = rows.into_iter().chain(tape.take()).map(|row| (0,row)).collect();
    let replay = |answer: &dyn Fn(usize,Vec<Envelope>) -> Vec<Envelope>| -> io::Result<Vec<Vec<Envelope>>> {
        let tape = crate::tape::Tape::replay(rows.clone());
        // As cli::replayed builds a recorded server: its link and listener from the tape, then taped (its port and key).
        let inputs = crate::io::Inputs::new(tape.clone());
        let link = Stream::replayed(&tape,"link",Way::udp(key,Role::Server,conn::CONFIG,None).unwrap(),true,None,&inputs)?;
        let listener = crate::io::Resource::open(tape.clone(),"link.discovery/listener".into(),None)?;
        let mut server = crate::host::Server::on(link,Some(listener),at.port(),key,None,tape.clone(),&inputs)?;
        server.taped(&tape,&inputs)?;
        let mut got = Vec::new();
        for (index,(now,ready)) in passes.iter().enumerate() {
            let came = server.receive(*now,ready)?.unwrap_or_default();
            server.send(*now,answer(index,came.clone()))?;
            got.push(came);
        }
        drop(server);
        tape.finish().map(|()| got)
    };
    let same = replay(&|_,came| came).map_err(|e| e.to_string());
    let other = replay(&|_,mut came| { came.push(chunk(9)); came }).map(drop).map_err(|e| e.to_string());
    assert!(came.iter().any(|got| !got.is_empty()) && rows.iter().any(|(_,row)| row.section.starts_with("link.discovery/")));
    assert_eq!((same,other),(Ok(came),Err(format!("invalid file capture: record {first} on link: expected send, got send; arguments match: false"))));
}

#[test]
fn paced_file_producer_wakes_when_the_next_slot_opens() {
    let (mut viewer, mut server) = pair();
    server.hello = true;
    for datagram in server.datagrams(70).unwrap() { viewer.open(90, &datagram).unwrap(); }
    for datagram in viewer.datagrams(120).unwrap() { server.open(140, &datagram).unwrap(); }
    let file = Envelope::Notify(EnvelopeNotify { route: 0, part: commands::FilesOpen::PART, notify: 0, data: include_bytes!("../../term/fixtures/apps/batcat.stream")[..1000].to_vec() });
    server.push(file);
    assert!(!server.datagrams(150).unwrap().is_empty());
    assert_eq!(server.queue.len(), 0);
    let slot = server.way.when(class::FILES).expect("bulk window permits another packet");
    assert!(slot > 150, "bulk pacing must defer the next packet: {slot}");
    assert_eq!(server.budget(150, Class::Files), 0);
    assert!(server.deadline(150).is_some_and(|deadline| deadline <= slot), "the waiting file producer needs a wake by its pacing slot {slot}; got {:?}", server.deadline(150));
    assert!(server.deadline(slot).is_none_or(|deadline| deadline > slot), "an idle producer must not spin once the slot opens");
}

/// A pane's clipboard copy (a once-notification, lifetime 10 s).
fn copied(text: &str) -> Envelope {
    let notify = messages::api::Notify::Pty(messages::api::notify::Pty::Event(messages::api::PtyEvent { object: Some(1), position: 1,
        what: messages::api::PtyHappened::Copy(messages::api::PtyHappenedCopy { location: 0, contents: vec![messages::api::PtyData { mime: "text/plain".into(), data: text.into() }] }) }));
    let (part, notify_id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify: notify_id, data: notify.encoded() })
}

/// Spec "Mosh": a once-notification lost on the way is sent again (unlike a state), and comes once.
#[test]
fn a_lost_once_notification_comes_again_once() {
    let (mut viewer, mut server) = pair();
    server.push(copied("a"));
    assert_eq!(carry(&mut server, &mut viewer, 100, &|_| false), vec![]);
    assert_eq!(run(&mut viewer, &mut server, 150, 5_000), (vec![copied("a")], vec![]));
}

/// :34 "better skip a clipboard copy than write it hours late": past its lifetime it is not sent again.
#[test]
fn a_once_notification_past_its_lifetime_is_not_sent_again() {
    let (mut viewer, mut server) = pair();
    server.push(copied("a"));
    let mut lost = Vec::new();
    for now in (100..11_000).step_by(50) {
        lost.extend(carry(&mut server, &mut viewer, now, &|_| false));
        carry(&mut viewer, &mut server, now + 10, &|_| true);
    }
    assert_eq!((lost, run(&mut viewer, &mut server, 11_000, 15_000)), (vec![], (vec![], vec![])));
}

/// A once-notification that arrived but whose ack was lost is sent again: the receiving lanes take it once.
#[test]
fn a_once_notification_whose_ack_was_lost_comes_once() {
    let (mut viewer, mut server) = pair();
    server.push(copied("a"));
    let mut got = carry(&mut server, &mut viewer, 100, &|_| true);
    for now in (150..1_500).step_by(50) {
        carry(&mut viewer, &mut server, now, &|_| false);
        got.extend(carry(&mut server, &mut viewer, now + 10, &|_| true));
    }
    let (rest, _) = run(&mut viewer, &mut server, 1_500, 5_000);
    assert_eq!([got, rest].concat(), vec![copied("a")]);
}

/// Spec "Phase 2", "Protocols": a reader skips a value it does not know; a stream frame of a lane kind it does not know
/// (one a newer peer added) is skipped, and the link goes on.
#[test]
fn a_lane_kind_a_reader_does_not_know_is_skipped() {
    let (mut viewer, mut server) = pair();
    let mut frame = Vec::new();
    Frame::Stream(crate::udp::frame::Stream { object: 0, kind: 0xfe, offset: 7, data: vec![1, 2, 3] }).encode(&mut frame);
    let sent = server.way.send(100, &[Candidate { frame, item: Some(Item::Once), eliciting: true, class: class::INPUT }]).expect("a datagram");
    let skipped = viewer.open(100, &sent.0).unwrap().0;
    server.push(command(1));
    assert_eq!((skipped, carry(&mut server, &mut viewer, 150, &|_| true)), (vec![], vec![command(1)]));
}


/// A statistics tick that cannot produce a sample must leave the UDP carrier free to ping and acknowledge it.
/// Use the actual permission and stats parts: no stats.sample grant, so no sampler starts and no sample leaves.
#[cfg(feature = "local")]
#[test]
fn denied_statistics_do_not_block_the_carriers_heartbeat() {
    use crate::{parts::{helper::Helper, permission::Permission, stats::Stats}, surface::{Peer, Reactor}};
    use messages::api::{Outcome, StatsGetParams};
    let helper = Helper::fixture(true);
    let permission = Permission::new(helper.clone(), Peer::Udp).unwrap();
    assert!(!crate::parts::permission::permits(&helper.policy(), "stats.sample"));
    let mut reactor = Reactor::new(vec![Box::new(permission), Box::new(Stats::new(helper).unwrap())], Peer::Udp);
    let (mut viewer, mut server) = pair();
    viewer.push(Envelope::Call(EnvelopeCall { route: 0, call: 1, part: commands::StatsGet::PART,
        command: commands::StatsGet::ID, params: StatsGetParams::default().encoded() }));
    let calls = carry(&mut viewer, &mut server, 100, &|_| true);
    assert_eq!(calls.len(), 1);
    let ready = vec![(false, false); reactor.descriptors().len()];
    let responses = reactor.step(100, calls, &ready, |class| server.budget(100, class)).unwrap();
    assert!(matches!(&responses[..], [Envelope::Result(r)] if r.call == 1 &&
        matches!(&r.outcome, Outcome::Error(error) if error.starts_with("permission_denied:"))));
    for response in responses { server.push(response); }
    assert_eq!(carry(&mut server, &mut viewer, 130, &|_| true).len(), 1);
    assert_eq!(run(&mut viewer, &mut server, 150, 500), (vec![], vec![]));
    assert_eq!(reactor.deadline(500), None, "a denied producer has no sampling deadline");
    let ping = viewer.deadline(500).expect("the carrier still has its own deadline");
    assert!((3000..=3500).contains(&ping), "the normal three-second carrier heartbeat: {ping}");
    let ready = vec![(false, false); reactor.descriptors().len()];
    assert!(reactor.step(ping, vec![], &ready, |class| server.budget(ping, class)).unwrap().is_empty());
    let packets = viewer.datagrams(ping).unwrap();
    assert!(!packets.is_empty(), "no sample leaves, but the heartbeat does");
    for packet in packets { assert!(server.open(ping, &packet).unwrap().0.is_empty()); }
    assert_eq!(server.heard(), Some(ping));
    let answer = server.deadline(ping).expect("the peer owes the heartbeat an acknowledgement");
    let ready = vec![(false, false); reactor.descriptors().len()];
    assert!(reactor.step(answer, vec![], &ready, |class| server.budget(answer, class)).unwrap().is_empty());
    let packets = server.datagrams(answer).unwrap();
    assert!(!packets.is_empty());
    for packet in packets { assert!(viewer.open(answer, &packet).unwrap().0.is_empty()); }
    assert_eq!(viewer.heard(), Some(answer), "the denied producer did not prevent the reply either");
    reactor.end(answer);
}


/// A server whose viewer goes quiet (its heartbeat every 3 s stops: the app quit, its phone slept) is unattended after
/// UNATTENDED, and attended again once the viewer is heard (Timing::attended: an unviewed helper samples nothing and lets
/// go of the herdr terminals its views held).
#[test]
fn a_server_is_unattended_once_its_viewer_is_quiet_and_attended_again_when_heard() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let mut server = Stream::server(socket,Way::udp(Key([7;16]),Role::Server,conn::CONFIG,None).unwrap()).unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut viewer = Lanes::new(Way::udp(Key([7;16]),Role::Client,conn::VIEWER,Some(1)).unwrap(),true);
    let first = opens().remove(0);
    viewer.push(first.clone());
    for packet in viewer.datagrams(100).unwrap() { client.send_to(&packet,address).unwrap(); }
    assert_eq!(server.receive(100,&arrived(&server)).unwrap(),Some(vec![first.clone()]));
    let heard = server.heard().unwrap();
    server.flush(heard + UNATTENDED - 1).unwrap();
    assert!(server.lanes.timing.attended(),"heard within UNATTENDED");
    server.flush(heard + UNATTENDED).unwrap();
    assert!(!server.lanes.timing.attended(),"quiet for UNATTENDED");
    let mut again = first;
    if let Envelope::Call(call) = &mut again { call.call += 1; }
    viewer.push(again.clone());
    for packet in viewer.datagrams(heard + UNATTENDED + 1).unwrap() { client.send_to(&packet,address).unwrap(); }
    assert_eq!(server.receive(heard + UNATTENDED + 1,&arrived(&server)).unwrap(),Some(vec![again]));
    server.flush(heard + UNATTENDED + 1).unwrap();
    assert!(server.lanes.timing.attended(),"heard again");
}

/// Spec "Timings": a remote echo-off pane's state protects UDP input without app-specific signaling.
#[cfg(feature = "capture")]
#[test]
fn a_remote_password_state_protects_keys_on_its_udp_link() {
    if isolation::isolated() { return; }
    use messages::api::{PtyOpenParams, PtySendParams, PtyState, PtyStatus, PtyUpdate};
    use crate::surface::{Peer, Reactor};
    use std::os::fd::AsRawFd;
    for route in [17, 87] {
        let (viewer, mut server) = pair();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut stream = Stream::viewer(socket, peer.local_addr().unwrap(), Way::udp(Key([7;16]), Role::Client, conn::VIEWER, Some(1)).unwrap()).unwrap();
        stream.lanes = viewer;
        let parts = crate::parts::replay(Default::default(), route, Box::new(stream)).unwrap();
        let mut reactor = Reactor::new(parts, Peer::App);
        // `wait`: ms for something to arrive (loopback delivers a datagram a moment after its send on Darwin).
        let step = |reactor: &mut Reactor, now, input, wait| {
            let fds = reactor.descriptors();
            let ready = crate::io::wait_on(&fds.iter().map(|(fd,r,w)| Ok((fd.host()?,*r,*w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(wait));
            reactor.step(now, input, &ready, |_| 65536).unwrap()
        };
        // What the link sent: everything that arrives until 500 ms pass with nothing more.
        let drain = |server: &mut Lanes, now| {
            let mut got = Vec::new();
            let mut buffer = [0;65536];
            while crate::io::wait(&[(peer.as_raw_fd(), false)], Some(500))[0].0 {
                loop {
                    match peer.recv(&mut buffer) {
                        Ok(size) => got.extend(server.open(now, &buffer[..size]).unwrap().0),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => panic!("UDP receiver: {error}"),
                    }
                }
            }
            got
        };
        let call = |call, command, params| Envelope::Call(EnvelopeCall { route, call, part: commands::PtyOpen::PART, command, params });
        step(&mut reactor, 80, vec![call(1, commands::PtyOpen::ID, PtyOpenParams { object:7, pane:1, grid:None,above:None }.encoded())], 0);
        let opened = drain(&mut server, 80);
        let object = opened.iter().find_map(|e| match e {
            Envelope::Call(c) if c.command == commands::PtyOpen::ID => PtyOpenParams::decode(&c.params).map(|p| p.object),
            _ => None,
        }).expect("the real host link took the open");
        let state = Notify::Pty(notify::Pty::State(PtyUpdate { object, version:1,
            state:Some(PtyState { status:PtyStatus { password_input:true, ..Default::default() }, ..Default::default() }), ..Default::default() }));
        let (part, notify) = state.id();
        server.push(Envelope::Notify(EnvelopeNotify { route:0, part, notify, data:state.encoded() }));
        for datagram in server.datagrams(90).unwrap() { peer.send_to(&datagram, address).unwrap(); }
        let heard = step(&mut reactor, 90, vec![], 5000);
        assert!(heard.iter().any(|e| matches!(e, Envelope::Notify(n) if n.route == route && matches!(Notify::read(n.part,n.notify,&n.data), Some(Notify::Pty(notify::Pty::State(PtyUpdate { state:Some(PtyState { status:PtyStatus { password_input:true, .. }, .. }), .. })))))), "the app heard the remote password state");
        drain(&mut server, 90);
        let key = call(2, commands::PtySend::ID, PtySendParams { object:7, bytes:b"secret".to_vec() }.encoded());
        step(&mut reactor, 101, vec![key.clone()], 0);
        assert!(drain(&mut server, 101).is_empty(), "a password key must not expose its arrival time on UDP");
        step(&mut reactor, 120, vec![], 0);
        let delivered = drain(&mut server, 120);
        assert!(delivered.iter().any(|e| matches!(e, Envelope::Call(c) if c.command == commands::PtySend::ID && PtySendParams::decode(&c.params).is_some_and(|p| p.object == object && p.bytes == b"secret"))), "the queued password key reaches its pane on the next tick: {delivered:?}");
    }
}

/// Spec "Timings": an echo-off pane carries its flag into fixed-rate UDP input, including routed panes.
#[test]
fn password_keys_wait_for_ticks_and_idle_ticks_hide_their_timing() {
    use messages::api::{PtySendParams, PtyUpdate, PtyState};
    for route in [0, 17] {
        let (mut viewer, mut server) = pair();
        let state = PtyState { status: messages::api::PtyStatus { password_input: true, ..Default::default() }, ..Default::default() };
        let mut receiver = crate::parts::pty::Receiver::default();
        let open = Envelope::Call(EnvelopeCall { route, call: 1, part: commands::PtyOpen::PART, command: commands::PtyOpen::ID, params: messages::api::PtyOpenParams { object: 7, pane: 1, grid: None, above: None }.encoded() });
        receiver.relay(open, 90);
        let notify = Notify::Pty(notify::Pty::State(PtyUpdate { object: 7, version: 1, state: Some(state), ..Default::default() }));
        let (part, id) = notify.id();
        receiver.heard(route, Envelope::Notify(EnvelopeNotify { route, part, notify: id, data: notify.encoded() }), 90);
        let mut out = crate::surface::Out::default();
        out.password_routes = receiver.password_routes();
        viewer.password(out.password());
        viewer.queue.now = 101;
        let key = Envelope::Call(EnvelopeCall { route, call: 2, part: commands::PtySend::PART, command: commands::PtySend::ID, params: PtySendParams { object: 7, bytes: b"x".to_vec() }.encoded() });
        viewer.push(key.clone());
        assert!(viewer.datagrams(101).unwrap().is_empty(), "a password key must not expose its arrival time");
        assert_eq!(viewer.deadline(101), Some(120));
        assert_eq!(carry(&mut viewer, &mut server, 120, &|_| true), vec![key]);
        assert_eq!(viewer.deadline(121), Some(140), "idle cover keeps its own clock");
        let tick = viewer.datagrams(140).unwrap();
        assert!(!tick.is_empty(), "idle chaff hides the absence of another key");
        assert!(viewer.datagrams(141).unwrap().is_empty());
        for datagram in tick { assert!(server.open(140, &datagram).unwrap().0.is_empty()); }
        for at in (160..=540).step_by(20) { viewer.datagrams(at).unwrap(); }
        assert!(viewer.datagrams(541).unwrap().is_empty(), "chaff ends after a bounded tail");
        viewer.password(false);
        viewer.queue.now = 550;
        let key = Envelope::Call(EnvelopeCall { route, call: 3, part: commands::PtySend::PART, command: commands::PtySend::ID, params: PtySendParams { object: 7, bytes: b"y".to_vec() }.encoded() });
        viewer.push(key.clone());
        assert_eq!(carry(&mut viewer, &mut server, 550, &|_| true), vec![key], "echo-on input remains immediate");
    }
}

/// Echo-off keystrokes arriving within a tick are batched, without changing their order.
#[test]
fn password_keys_share_a_tick_and_later_keys_extend_the_cover_tail() {
    use messages::api::PtySendParams;
    let (mut viewer, mut server) = pair();
    viewer.password(true);
    let key = |call, byte| Envelope::Call(EnvelopeCall { route: 9, call, part: commands::PtySend::PART,
        command: commands::PtySend::ID, params: PtySendParams { object: 7, bytes: vec![byte] }.encoded() });
    viewer.queue.now = 101;
    viewer.push(key(1, b'a'));
    viewer.queue.now = 119;
    viewer.push(key(2, b'b'));
    assert!(viewer.datagrams(119).unwrap().is_empty());
    assert_eq!(carry(&mut viewer, &mut server, 120, &|_| true), vec![key(1,b'a'), key(2,b'b')]);
    for at in (140..=480).step_by(20) { carry(&mut viewer, &mut server, at, &|_| true); }
    viewer.queue.now = 499;
    viewer.push(key(3,b'c'));
    assert!(viewer.datagrams(499).unwrap().is_empty());
    assert_eq!(carry(&mut viewer, &mut server, 500, &|_| true), vec![key(3,b'c')]);
    carry(&mut viewer, &mut server, 520, &|_| true);
    assert_eq!(viewer.deadline(521), Some(540));
    assert!(!viewer.datagrams(540).unwrap().is_empty(), "a later key extends idle cover");
}

/// A viewer sends to the host its own ssh reached, never to an address the host names (api udp_server; mosh's client
/// never follows its server either: only a server follows its viewer, spec "ability to change ip easily on client").
/// A host holds the session's key, so what it sends from another address is authentic: it is heard, and this side's
/// datagrams still go where its ssh reached the host, not to the address that datagram came from.
#[test]
fn a_viewer_never_follows_its_host_to_another_address() {
    use crate::surface::Link as _;
    let reached = UdpSocket::bind("127.0.0.1:0").unwrap();
    let elsewhere = UdpSocket::bind("127.0.0.1:0").unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let mut viewer = Stream::viewer(socket, reached.local_addr().unwrap(), Way::udp(Key([7;16]),Role::Client,conn::VIEWER,Some(1)).unwrap()).unwrap();
    let mut host = Lanes::new(Way::udp(Key([7;16]),Role::Server,conn::CONFIG,None).unwrap(),false);
    let first = opens().remove(0);
    viewer.send(100, vec![first.clone()]).unwrap();
    let mut buffer = [0; 65536];
    reached.set_read_timeout(Some(std::time::Duration::from_millis(200))).unwrap();
    // The viewer's datagrams reach the host where ssh reached it, until its call is there.
    let mut heard = Vec::new();
    for now in 100..150 {
        viewer.send(now, Vec::new()).unwrap();
        while let Ok(size) = reached.recv(&mut buffer) { heard.extend(host.open(now, &buffer[..size]).unwrap().0); }
        if !heard.is_empty() { break }
    }
    assert_eq!(heard, vec![first.clone()]);
    let Envelope::Call(call) = &first else { unreachable!("an open is a call") };
    let answer = Envelope::Result(messages::api::EnvelopeResult { route: call.route, call: call.call, outcome: messages::api::Outcome::Ok(Vec::new()) });
    host.push(answer.clone());
    // The host's answer comes from another address than the one this side's ssh reached.
    for packet in host.datagrams(100).unwrap() { elsewhere.send_to(&packet, address).unwrap(); }
    let ready = crate::io::wait_on(&viewer.descriptors().iter().map(|(fd,r,w)| Ok((fd.host()?,*r,*w))).collect::<io::Result<Vec<_>>>().unwrap(), Some(5000));
    assert_eq!(viewer.receive(100, &ready).unwrap(), Some(vec![answer]), "what the host says with the session's key is heard");
    assert_eq!(viewer.link.peer(), Some(reached.local_addr().unwrap()), "the viewer sends to the address the host's datagram came from");
}

/// A viewer's lanes and a server's sharing a key, nothing sent yet: the viewer's hello goes on the first step.
fn fresh() -> (Lanes, Lanes) {
    let key = Key([7; 16]);
    (Lanes::new(Way::udp(key, Role::Client, crate::udp::conn::VIEWER, Some(1)).unwrap(), true),
        Lanes::new(Way::udp(key, Role::Server, crate::udp::conn::CONFIG, None).unwrap(), false))
}

/// A pane's piece of a screen for `object` of `len` bytes that do not compress: its root (`index` None) or a chunk.
fn sized_piece(object: u32, version: u64, index: Option<u32>, len: usize) -> Envelope {
    let data: Vec<u8> = (0..len.div_ceil(32) as u32).flat_map(|n| messages::sha256::hash(format!("{object}/{version}/{index:?}/{n}").as_bytes())).take(len).collect();
    let notify = Notify::Pty(match index {
        None => notify::Pty::Root(messages::api::StateRoot { object, version, count: 1, root: data }),
        Some(index) => notify::Pty::Chunk(messages::api::StateChunk { object, index: index.into(), data }),
    });
    let (part, id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })
}

fn size(envelope: &Envelope) -> u64 {
    let mut bytes = Vec::new();
    messages::wire::sized(&mut bytes, |out| envelope.write(out));
    bytes.len() as u64
}

/// What typing over a path cost (`typing`).
#[derive(Debug)]
struct Typed { keys: usize, echoed: usize, payload: u64, sent: u64, datagrams: u64, echoes: Vec<u64>, idle: u64, unacked: u64, stats: [crate::udp::conn::Stats; 2] }

/// Typing over `shape`: words of six keys 150 ms apart and 1.5 s between words, for `seconds`, each key answered by the server with its result and a screen (a
/// root of 40 bytes and a chunk of 300), then quiet for 20 s. Payload: the envelopes' bytes given to either side's
/// lanes; sent: the datagrams' bytes, both ways; echoes: each key's result's time from its send (ms, sorted).
fn typing(shape: [crate::udp::fixture::Shape; 2], seconds: u64, seed: u64) -> Typed {
    use std::collections::HashMap;
    let (mut viewer, mut server) = fresh();
    let mut path = crate::udp::fixture::Path::new(shape, seed);
    let (mut next, mut call, mut seen, mut payload) = (1000u64, 0u64, 0usize, 0u64);
    let mut keys: HashMap<u64, u64> = HashMap::new();
    let end = seconds * 1000 + 1000;
    let got = path.run([&mut viewer, &mut server], end + 20_000, |now, [viewer, server], got| {
        for (_, envelope) in &got[1][seen..] {
            let Envelope::Call(c) = envelope else { continue };
            if c.part != commands::PtySend::PART { continue }
            let answer = [Envelope::Result(messages::api::EnvelopeResult { route: 0, call: c.call, outcome: messages::api::Outcome::Ok(vec![]) }),
                sized_piece(7, c.call, None, 40), sized_piece(7, c.call, Some(0), 300)];
            for envelope in answer { payload += size(&envelope); server.push(envelope); }
        }
        seen = got[1].len();
        if now >= next && now < end {
            call += 1;
            let key = Envelope::Call(EnvelopeCall { route: 0, call, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![b'a' + (call % 26) as u8] });
            payload += size(&key);
            viewer.push(key);
            keys.insert(call, now);
            next += if call % 6 == 0 { 1500 } else { 150 };
        }
        (next < end).then_some(next)
    });
    let mut echoes: Vec<u64> = got[0].iter().filter_map(|(at, e)| match e {
        Envelope::Result(r) => keys.get(&r.call).map(|sent| at - sent),
        _ => None,
    }).collect();
    echoes.sort();
    let unacked = [&viewer, &server].iter().flat_map(|lanes| &lanes.out).map(|out| out.classes.back().map_or(0, |(_, end, _)| end - out.bytes.floor())).sum();
    let stats = [viewer.way.conn().unwrap().stats(), server.way.conn().unwrap().stats()];
    Typed { keys: keys.len(), echoed: echoes.len(), payload, sent: path.sent[0].0 + path.sent[1].0, datagrams: path.sent[0].1 + path.sent[1].1, echoes, idle: path.idle, unacked, stats }
}

/// The bed's `devtools-slow-3g` (helper/bed/cases.json: 1000 ms and 400 kbit/s each way), two minutes of typing: bytes
/// sent against payload (docs/benchmarks.md, "The UDP link on a simulated path"). A measurement: run by name.
#[test]
#[ignore = "a measurement (docs/benchmarks.md)"]
fn bench_typing_on_slow_3g() {
    use crate::udp::fixture::Shape;
    let slow = Shape::delay(1000).rate(400_000);
    for seed in 1..=3 {
        let t = typing([slow; 2], 120, seed);
        let at = |q: usize| t.echoes.get(t.echoes.len().saturating_sub(1) * q / 100).copied().unwrap_or(0);
        println!("UDPSIM slow-3g seed {seed} keys {} echoed {} payload {} sent {} datagrams {} ratio {:.2} echo_p50 {} echo_p95 {} idle_wakeups {} unacked_at_end {}",
            t.keys, t.echoed, t.payload, t.sent, t.datagrams, t.sent as f64 / t.payload as f64, at(50), at(95), t.idle, t.unacked);
        for (side, stats) in ["viewer", "server"].iter().zip(t.stats) {
            println!("UDPSIM   {side}: sent {} acked {} lost {} probes {} copies {}", stats.sent, stats.acked, stats.lost, stats.probes, stats.copies);
        }
    }
}

/// What `exchange` saw: bytes given to the lanes, bytes sent, and whether every envelope came, in order, with every
/// ordered byte acknowledged at the end.
#[derive(Debug)]
struct Exchanged { payload: u64, sent: u64, complete: bool, acknowledged: bool, idle: u64, stats: [crate::udp::conn::Stats; 2] }

/// Commands from the viewer, 100 ms apart for 20 s and of 10 to 3,000 bytes that do not compress, each answered by the server
/// when it comes with a result of 10 to 5,000 bytes; over `shape` until `until` ms.
fn exchange(shape: [crate::udp::fixture::Shape; 2], seed: u64, until: u64) -> Exchanged {
    let (mut viewer, mut server) = fresh();
    let mut path = crate::udp::fixture::Path::new(shape, seed);
    let mut random = crate::udp::fixture::Random::new(seed);
    let (mut next, mut call, mut seen, mut payload) = (1000u64, 0u64, 0usize, 0u64);
    let (mut asked, mut answered) = (Vec::new(), Vec::new());
    let got = path.run([&mut viewer, &mut server], until, |now, [viewer, server], got| {
        for (_, envelope) in &got[1][seen..] {
            let Envelope::Call(c) = envelope else { continue };
            let len = 10 + random.below(4990) as usize;
            let result = Envelope::Result(messages::api::EnvelopeResult { route: 0, call: c.call, outcome: messages::api::Outcome::Ok((0..len).map(|_| random.next() as u8).collect()) });
            payload += size(&result);
            answered.push(result.clone());
            server.push(result);
        }
        seen = got[1].len();
        if now >= next && call < 200 {
            call += 1;
            let len = 10 + random.below(2990) as usize;
            let params = (0..len).map(|_| random.next() as u8).collect();
            let command = Envelope::Call(EnvelopeCall { route: 0, call, part: 8, command: 1, params });
            payload += size(&command);
            asked.push(command.clone());
            viewer.push(command);
            next += 100;
        }
        (call < 200).then_some(next)
    });
    let came = |side: usize| got[side].iter().map(|(_, e)| e.clone()).collect::<Vec<_>>();
    let acknowledged = [&viewer, &server].iter().flat_map(|lanes| &lanes.out).all(|out| out.classes.is_empty() && out.bytes.idle());
    let stats = [viewer.way.conn().unwrap().stats(), server.way.conn().unwrap().stats()];
    Exchanged { payload, sent: path.sent[0].0 + path.sent[1].0, complete: came(1) == asked && came(0) == answered, acknowledged, idle: path.idle, stats }
}

/// Issue-3 sweep, printed: run by name.
#[test]
#[ignore = "a measurement"]
fn bench_exchange() {
    use crate::udp::fixture::Shape;
    for (name, shape) in [("1000ms", Shape::delay(1000)), ("1000ms 5% loss", Shape::delay(1000).loss(50_000)), ("slow-3g", Shape::delay(1000).rate(400_000)), ("50ms", Shape::delay(50)), ("50ms 5% loss", Shape::delay(50).loss(50_000))] {
        for seed in 1..=3 {
            let e = exchange([shape; 2], seed, 300_000);
            println!("UDPSIM exchange {name} seed {seed}: complete {} acknowledged {} payload {} sent {} ratio {:.2} idle {} viewer lost {} probes {} copies {} server lost {} probes {} copies {}",
                e.complete, e.acknowledged, e.payload, e.sent, e.sent as f64 / e.payload as f64, e.idle, e.stats[0].lost, e.stats[0].probes, e.stats[0].copies, e.stats[1].lost, e.stats[1].probes, e.stats[1].copies);
        }
    }
}


/// Ordered bytes past the window (3 MiB of commands on one stream, the window 1 MiB): once the window's bytes are in
/// flight the rest waits for acks, and the lanes have nothing to do until one comes or a timer runs out; an ack opens
/// the window again at once.
#[test]
fn ordered_bytes_past_the_window_wait_without_spinning() {
    let (mut viewer, mut server) = pair();
    for call in 0..3072 {
        viewer.push(Envelope::Call(EnvelopeCall { route: 0, call, part: 8, command: 1, params: vec![call as u8; 1000] }));
    }
    let mut sent = Vec::new();
    let mut now = 100;
    while viewer.sendable().is_some() {
        assert_eq!(viewer.deadline(now), Some(now), "window bytes go now");
        let datagrams = viewer.datagrams(now).unwrap();
        assert!(!datagrams.is_empty(), "the window's bytes go");
        sent.extend(datagrams);
        now += 1;
    }
    assert!(viewer.pending() > 0, "bytes past the window wait");
    assert!(viewer.deadline(now).is_some_and(|at| at > now), "nothing to do until an ack: {:?} at {now}", viewer.deadline(now));
    assert_eq!(viewer.datagrams(now).unwrap(), Vec::<Vec<u8>>::new());
    for datagram in &sent[..10] { server.open(now, datagram).unwrap(); }
    for datagram in server.datagrams(now + 1).unwrap() { viewer.open(now + 2, &datagram).unwrap(); }
    assert_eq!(viewer.deadline(now + 2), Some(now + 2), "an ack opens the window");
}

/// One envelope of 3 MiB (an upload) over a 50 ms, 20 Mbit/s path: its first datagram goes at once, the rest at the
/// pace; it arrives whole, and the lanes never wake for nothing meanwhile.
#[test]
fn a_large_envelope_goes_at_the_pace_without_spinning() {
    use crate::udp::fixture::{Path, Shape};
    let (mut viewer, mut server) = fresh();
    let mut path = Path::new([Shape::delay(25).rate(20_000_000); 2], 1);
    let big = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 8, command: 1, params: (0..3u32 << 20).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect() });
    let mut pushed = false;
    let got = path.run([&mut viewer, &mut server], 30_000, |now, [viewer, _], _| {
        if now >= 1000 && !pushed { viewer.push(big.clone()); pushed = true; }
        (!pushed).then_some(1000)
    });
    let at = got[1].iter().find(|(_, e)| *e == big).map(|(at, _)| *at);
    assert!(at.is_some_and(|at| at < 1000 + 3000), "3 MiB at 20 Mbit/s takes about 1.3 s: came at {at:?}");
    assert!(path.idle < 50, "woke for nothing {} times", path.idle);
}

/// A path of 1 s each way (the bed's devtools-slow-3g round trip), no loss: every envelope comes once and in order,
/// every ordered byte is acknowledged, and what is sent stays within a small multiple of the payload. Before, every
/// datagram was given up after a second, before its ack could come, and sent again for as long as the link lived.
#[test]
fn a_path_slower_than_a_second_acknowledges_what_it_carries() {
    use crate::udp::fixture::Shape;
    for shape in [Shape::delay(1000), Shape::delay(1000).rate(400_000)] {
        let e = exchange([shape; 2], 1, 300_000);
        assert!(e.complete && e.acknowledged && e.sent < 2 * e.payload && e.idle == 0, "{shape:?}: {e:?}");
        assert_eq!((e.stats[0].lost, e.stats[1].lost), (0, 0), "{shape:?}: nothing lost on a path that loses nothing");
    }
}

/// The same with loss, reordering and duplicates, on a slow path and a fast one, both ways: everything delivered once
/// and in order, all acknowledged, the bytes sent bounded (copies of small datagrams under loss, spurious losses
/// from reordering).
#[test]
fn a_damaged_path_delivers_everything_once_and_in_order() {
    use crate::udp::fixture::Shape;
    let damaged = |delay| Shape { duplicate: 50_000, reorder: 250_000, jitter: delay / 5, ..Shape::delay(delay).loss(50_000) };
    for (shape, seed) in [(Shape::delay(1000).loss(50_000), 1), (damaged(1000), 2), (damaged(20), 3), (Shape::delay(20).loss(100_000), 4)] {
        let e = exchange([shape; 2], seed, 300_000);
        assert!(e.complete && e.acknowledged && e.sent < 5 * e.payload && e.idle == 0, "{shape:?}: {e:?}");
    }
}

/// An outage of 45 s on a fast path while a command waits: it comes about a second after the path is back (the probe
/// backoff stays within a second there), as before.
#[test]
fn a_command_waiting_through_an_outage_comes_soon_after() {
    use crate::udp::fixture::{Path, Shape};
    let (mut viewer, mut server) = fresh();
    let mut path = Path::new([Shape::delay(25); 2], 1);
    path.run([&mut viewer, &mut server], 1000, |_, _, _| None);
    path.shape = [Shape::delay(25).loss(1_000_000); 2];
    let mut pushed = false;
    path.run([&mut viewer, &mut server], 46_000, |_, [viewer, _], _| { if !pushed { viewer.push(command(1)); pushed = true; } None });
    path.shape = [Shape::delay(25); 2];
    let got = path.run([&mut viewer, &mut server], 60_000, |_, _, _| None);
    let at = got[1].iter().find(|(_, e)| *e == command(1)).map(|(at, _)| *at);
    assert!(at.is_some_and(|at| at <= 46_000 + 1100), "the command came at {at:?}");
}

/// A chat's state piece of `len` bytes that do not compress (a transcript opening: chat.chunk).
fn chat_piece(object: u32, index: u64, len: usize) -> Envelope {
    let data: Vec<u8> = (0..len.div_ceil(32) as u64).flat_map(|n| messages::sha256::hash(format!("{object}/{index}/{n}").as_bytes())).take(len).collect();
    let notify = Notify::Chat(notify::Chat::Chunk(messages::api::StateChunk { object, index, data }));
    let (part, id) = notify.id();
    Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })
}

/// A transcript opening over a 2 Mbit/s path (25 ms each way): 1 MB of chat state queued, then a keystroke. Its
/// echo's screen goes before the chat's pieces, which wait for the pace, not at the path's bottleneck: it comes about a
/// round trip after the key went (plus the pace's 10 ms of queue), not seconds behind the transcript. The transcript
/// still comes whole.
#[test]
fn a_keystroke_is_echoed_while_a_transcript_opens_on_a_slow_link() {
    use crate::udp::fixture::{Path, Shape};
    let (mut viewer, mut server) = fresh();
    let mut path = Path::new([Shape::delay(25).rate(2_000_000); 2], 1);
    path.run([&mut viewer, &mut server], 1000, |_, _, _| None);
    let pieces: Vec<Envelope> = (0..1000).map(|index| chat_piece(50, index, 1000)).collect();
    for piece in &pieces { server.push(piece.clone()); }
    let key = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![b'a'] });
    let echo = sized_piece(7, 1, Some(0), 300);
    let (mut typed, mut echoed) = (false, false);
    let got = path.run([&mut viewer, &mut server], 30_000, |now, [viewer, server], got| {
        if now >= 1500 && !typed { viewer.push(key.clone()); typed = true; }
        if !echoed && got[1].iter().any(|(_, e)| *e == key) { server.push(sized_piece(7, 1, None, 40)); server.push(echo.clone()); echoed = true; }
        (!typed).then_some(1500)
    });
    let at = got[0].iter().find(|(_, e)| *e == echo).map(|(at, _)| *at);
    assert!(at.is_some_and(|at| at <= 1500 + 50 + 30), "the echo came at {at:?}");
    let transcript: Vec<Envelope> = got[0].iter().filter(|(_, e)| pieces.contains(e)).map(|(_, e)| e.clone()).collect();
    assert_eq!(transcript.len(), pieces.len(), "the transcript comes whole");
}

/// The queue's byte count (the link report's queue_bytes) is what its envelopes encode to, as they are pushed, take
/// one another's place, expire and go.
#[test]
fn the_queues_bytes_follow_what_waits() {
    let mut queue = Queue::default();
    let encoded = |queue: &Queue| queue.iter(Class::Keys).map(|(_, e)| size(e) as usize).sum::<usize>();
    let state = |version: u64| {
        let notify = Notify::Pty(notify::Pty::State(PtyUpdate { object: 3, version, ..Default::default() }));
        let (part, id) = notify.id();
        Envelope::Notify(EnvelopeNotify { route: 0, part, notify: id, data: notify.encoded() })
    };
    queue.push(state(1));
    assert_eq!(queue.bytes(), encoded(&queue));
    queue.push(state(2));
    assert_eq!((queue.len(), queue.bytes()), (1, encoded(&queue)), "the newer state takes the waiting one's place");
    queue.push(piece_of(4, Some(1)));
    queue.push(copied("a"));
    assert_eq!((queue.len(), queue.bytes()), (3, encoded(&queue)));
    queue.now = 60_000;
    queue.expire();
    assert_eq!((queue.len(), queue.bytes()), (2, encoded(&queue)));
    queue.pop(Class::Keys, Class::Files);
    assert_eq!((queue.len(), queue.bytes()), (1, encoded(&queue)));
    queue.pop(Class::Keys, Class::Files);
    assert_eq!(queue.bytes(), 0);
}

/// Typing during an upload: a 3 MiB call from the viewer over a 20 Mbit/s path (25 ms each way), a key 200 ms later
/// answered by the server with a screen. Printed: the echo's time from the key, and when the upload came. Run by name.
#[test]
#[ignore = "a measurement"]
fn bench_echo_during_upload() {
    use crate::udp::fixture::{Path, Shape};
    for (name, shape) in [("20mbit-50ms", Shape::delay(25).rate(20_000_000)), ("2mbit-50ms", Shape::delay(25).rate(2_000_000))] {
        let (mut viewer, mut server) = fresh();
        let mut path = Path::new([shape; 2], 1);
        let big = Envelope::Call(EnvelopeCall { route: 0, call: 1, part: 8, command: 1, params: (0..3u32 << 20).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect() });
        let key = Envelope::Call(EnvelopeCall { route: 0, call: 2, part: commands::PtySend::PART, command: commands::PtySend::ID, params: vec![b'a'] });
        let echo = sized_piece(7, 1, Some(0), 300);
        let (mut step, mut echoed) = (0, false);
        let got = path.run([&mut viewer, &mut server], 120_000, |now, [viewer, server], got| {
            if step == 0 && now >= 1000 { viewer.push(big.clone()); step = 1; }
            if step == 1 && now >= 1200 { viewer.push(key.clone()); step = 2; }
            if !echoed && got[1].iter().any(|(_, e)| *e == key) { server.push(sized_piece(7, 1, None, 40)); server.push(echo.clone()); echoed = true; }
            match step { 0 => Some(1000), 1 => Some(1200), _ => None }
        });
        let echo_at = got[0].iter().find(|(_, e)| *e == echo).map(|(at, _)| at - 1200);
        let upload_at = got[1].iter().find(|(_, e)| *e == big).map(|(at, _)| at - 1000);
        println!("UDPSIM upload {name}: echo {echo_at:?} ms after the key, upload {upload_at:?} ms, sent {:?}, idle {}", path.sent, path.idle);
    }
}

#[test]
fn way_open_rejects_short_preauth_datagrams() {
    let mut server = Way::udp(Key([9; 16]), Role::Server, conn::CONFIG, None).unwrap();
    let short = [0u8; 20];
    assert!(matches!(
        server.open(100, &short),
        Err(crate::udp::way::Drop::Conn(crate::udp::conn::Drop::Datagram(ssp::transport::Drop::Size)))
    ));
}

#[test]
fn incoming_ordered_stream_enforces_aggregate_byte_cap() {
    let mut server = Lanes::new(Way::udp(Key([7; 16]), Role::Server, conn::CONFIG, None).unwrap(), true);
    let mut viewer = Way::udp(Key([7; 16]), Role::Client, conn::VIEWER, Some(1)).unwrap();
    let mut tripped = false;
    let payload = vec![0x41u8; 1024];
    for stream in 1..=64u16 {
        for chunk in 0..600u64 {
            let offset = 1 + chunk * 1024;
            let mut frame = Vec::new();
            Frame::Stream(frame::Stream { object: stream, kind: ORDERED, offset, data: payload.clone() }).encode(&mut frame);
            let candidate = Candidate { frame, item: None, eliciting: true, class: class::INPUT };
            let now = 100 + u64::from(stream) * 1000 + chunk;
            if let Some((dgram, _)) = viewer.send(now, &[candidate]) {
                if server.open(now, &dgram).is_err() {
                    tripped = true;
                    break;
                }
            }
        }
        if tripped { break; }
    }
    assert!(tripped, "aggregate incoming ordered stream byte cap must reject unbounded out-of-order buffering");
}

#[test]
fn oversized_copy_recovers_lost_fragments_and_can_be_superseded() {
    let text: String = (0..10000u32).map(|i| (32 + messages::sha256::hash(&i.to_le_bytes())[0] % 90) as char).collect();
    for replace in [false, true] {
        let (mut viewer, mut server) = pair();
        let big = copied(&text);
        server.push(big.clone());
        assert!(carry(&mut server, &mut viewer, 100, &|i| i != 0).is_empty());
        assert!(server.fragments.first().is_some());
        if replace {
            server.push(copied("new"));
        }
        let (received, _) = run(&mut viewer, &mut server, 150, 9_000);
        assert_eq!(received, vec![if replace { copied("new") } else { big }]);
    }
}

#[test]
fn an_oversized_clipboard_copy_expires_during_loss() {
    let (mut viewer, mut server) = pair();
    let text: String = (0..10000u32).map(|i| (32 + messages::sha256::hash(&i.to_le_bytes())[0] % 90) as char).collect();
    let big = copied(&text);
    server.push(big.clone());
    for now in (100..11_000).step_by(50) {
        carry(&mut server, &mut viewer, now, &|_| false);
        carry(&mut viewer, &mut server, now + 10, &|_| true);
    }
    let (received, _) = run(&mut viewer, &mut server, 11_000, 30_000);
    assert!(received.is_empty(), "expired copy arrived");
}

#[test]
fn a_delayed_tail_cannot_finish_an_expired_copy() {
    for late in [false, true] {
        let (mut viewer, mut server) = pair();
        let text: String = (0..2200u32).map(|i| (32 + messages::sha256::hash(&i.to_le_bytes())[0] % 90) as char).collect();
        let copy = copied(&text);
        server.push(copy.clone());
        let packets = server.datagrams(100).unwrap();
        assert!(packets.len() > 1);
        assert!(viewer.open(100, &packets[0]).unwrap().0.is_empty());
        let now = if late { 11_000 } else { 200 };
        let mut received = Vec::new();
        for packet in &packets[1..] {
            received.extend(viewer.open(now, packet).unwrap().0);
        }
        assert_eq!(received, if late { vec![] } else { vec![copy] });
    }
}

#[test]
fn reordered_input_beyond_2048_gaps_delivers_every_call_and_the_next_key() {
    use messages::api::PtySendParams;
    let (mut viewer, mut server) = pair();
    let mut packets = vec![];
    for i in 0..4098 {
        viewer.push(Envelope::Call(EnvelopeCall {
            route: 0,
            call: i + 1,
            part: commands::PtySend::PART,
            command: commands::PtySend::ID,
            params: PtySendParams { object: 1, bytes: vec![b'x'] }.encoded(),
        }));
        let sent = viewer.datagrams(100).unwrap();
        assert_eq!(sent.len(), 1);
        packets.push(sent[0].clone());
        if i == 1 {
            server.open(100, &packets[1]).unwrap();
            carry(&mut server, &mut viewer, 100, &|_| true);
        }
    }
    let mut got = vec![];
    for i in (3..4098).step_by(2) {
        got.extend(server.open(101, &packets[i]).unwrap().0);
        if i % 64 == 63 || i == 4097 {
            carry(&mut server, &mut viewer, 101, &|_| true);
        }
    }
    assert!(got.is_empty());
    for i in (0..4098).step_by(2) {
        got.extend(server.open(102, &packets[i]).unwrap().0);
    }
    got.extend(run(&mut viewer, &mut server, 103, 10_000).1);
    assert_eq!(got.len(), 4098);
    for (i, envelope) in got.iter().enumerate() {
        assert!(matches!(envelope, Envelope::Call(call) if call.call == i as u64 + 1));
    }
    let next = Envelope::Call(EnvelopeCall {
        route: 0,
        call: 4099,
        part: commands::PtySend::PART,
        command: commands::PtySend::ID,
        params: PtySendParams { object: 1, bytes: vec![b'y'] }.encoded(),
    });
    viewer.push(next.clone());
    assert_eq!(run(&mut viewer, &mut server, 10_000, 20_000).1, vec![next]);
    assert!(viewer.out[0].bytes.idle());
}

#[test]
fn udp_close_is_deferred_and_bounded_even_after_ack() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let way = Way::udp(Key([7;16]), Role::Server, conn::CONFIG, None).unwrap();
    let remote = crate::relay::Remote::Udp(Stream::server(socket, way).unwrap());
    let release = remote.close(0).unwrap().expect("the close worker owns the stream");
    release().unwrap();
    assert_eq!([false, true].map(|ack| bye_wait(60_000, ack)), [2_000; 2]);
    assert_eq!(bye_wait(100, false), 300);
}

#[test]
fn ignored_incoming_calls_have_bounded_scope_tracking() {
    let (_, mut server) = pair();
    let mut call = opens().remove(0);
    for id in 0..INCOMING_CALLS + 100 {
        if let Envelope::Call(c) = &mut call { c.call = id as u64; }
        server.scope(&call, false);
    }
    assert_eq!(server.calls[1].len(), INCOMING_CALLS);
}
