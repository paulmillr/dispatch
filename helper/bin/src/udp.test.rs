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
    let mut viewer = Lanes::new(Way::udp(key,Role::Client,conn::VIEWER,Some(1)).unwrap(),true);
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.send_to(&viewer.bye(100).unwrap(),at).unwrap();
    let ready = crate::io::wait_on(&server.descriptors().into_iter().map(|(fd,r,w)|(fd.host().unwrap(),r,w)).collect::<Vec<_>>(),Some(1000));
    let observed = (server.receive(100,&ready).unwrap(),UnixStream::connect(&address).err().map(|e|e.kind()));
    drop(server);
    std::fs::remove_file(path).unwrap();
    assert_eq!(observed,(None,Some(io::ErrorKind::ConnectionRefused)));
}

/// A notification too large for one datagram (a clipboard copy from a remote editor; it used to end the link and
/// every native terminal on its host) goes on the ordered lane, whole, and what came after it goes on. What fits is
/// what fits compressed: these bytes do not compress.
#[test]
fn an_oversized_notify_goes_whole_on_the_ordered_lane() {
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
            let worker = scope.spawn(|| {
                let mut server = Lanes::new(Way::udp(Key([7;16]),Role::Server,conn::CONFIG,None).unwrap(),false);
                let mut buffer = vec![0;65536];
                let (size,_) = socket.recv_from(&mut buffer).unwrap();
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
            heard.recv().unwrap();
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

/// Spec mosh.md:33-34: a once-notification lost on the way is sent again (unlike a state), and comes once.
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

/// Spec mosh.md:120-121, :341: a reader skips a value it does not know; a stream frame of a lane kind it does not know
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

/// mosh.md Timings: a remote echo-off pane's state protects UDP input without app-specific signaling.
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

/// mosh.md:303-307: an echo-off pane carries its flag into fixed-rate UDP input, including routed panes.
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
