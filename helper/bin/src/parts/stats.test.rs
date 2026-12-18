use super::*;
#[path = "../../../plugins/stats/src/fixture.rs"]
mod fixture;
use messages::api::StatsProcesses;

/// Every recorded stats read (helper/plugins/stats fixtures/reads.txt: a remote Linux host, a remote Mac, the local Mac), as
/// the part's notifications of what the app draws (the 1-minute load, the first disk), in recording order.
fn recorded() -> Vec<notify::Stats> { fixture::recorded().into_iter().flatten().collect() }

/// A host's sends over UDP come in pieces, as this part sends them to a parent over UDP (state's Replace: a send's value,
/// its root, then every chunk). Through `heard`, the app gets a send's notifications on the host's route once all its
/// pieces came, in any order; with one piece lost, nothing, then the next send whole, then the late piece nothing more.
/// A whole notification passes as it is. The sends: every recorded read's rows in one, then the last three reads.
#[test]
fn heard_gives_the_app_whole_sends() {
    if isolation::isolated() { return; }
    let reads = recorded();
    let rows = reads.iter().filter_map(|v| if let notify::Stats::Processes(p) = v { Some(p.rows.clone()) } else { None }).flatten().collect();
    let big = vec![reads[0].clone(), notify::Stats::Processes(StatsProcesses { rows, truncated: false }), reads[2].clone()];
    let small = reads[reads.len() - 3..].to_vec();
    let route = 3;
    let envelope = |value: notify::Stats| {
        let value = api::Notify::Stats(value);
        let (part, notify) = value.id();
        Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })
    };
    let mut sent = State::default();
    let mut pieces = |send: &[notify::Stats]| -> Vec<Envelope> { sent.send(0, &statistics::encode(send), Recovery::Replace).into_iter().map(|n| envelope(statistics::carry(n))).collect() };
    let (first, second) = (pieces(&big), pieces(&small));
    assert!(first.len() > 2, "the big send takes several pieces");
    let start = || Stats::new(Helper::fixture(false)).unwrap();
    let heard = |part: &mut Stats, pieces: &[Envelope]| -> Vec<Envelope> { pieces.iter().flat_map(|p| part.heard(route, p.clone(), 0, &mut Out::default())).collect() };
    let mut shuffled = first.clone();
    shuffled.reverse();
    let mut part = start();
    assert_eq!(heard(&mut part, &shuffled), big.iter().cloned().map(envelope).collect::<Vec<_>>());
    for lost in 0..first.len() {
        let mut part = start();
        let kept: Vec<Envelope> = first.iter().enumerate().filter(|(i, _)| *i != lost).map(|(_, p)| p.clone()).collect();
        let got = [heard(&mut part, &kept), heard(&mut part, &second), heard(&mut part, &first[lost..=lost])];
        assert_eq!(got, [vec![], small.iter().cloned().map(envelope).collect(), vec![]], "piece {lost} lost");
    }
    let whole: Vec<Envelope> = small.iter().cloned().map(envelope).collect();
    assert_eq!(heard(&mut part, &whole), whole);
}

/// A job whose worker can no longer be stopped or waited for (reaped by someone else here; on a Mac, a kill of a group
/// only zombies are left in fails with EPERM) ends alone, on each way the part stops its jobs (the link's end, the
/// reactor's close): its jobs are gone and the part goes on serving.
#[test]
fn a_job_that_cannot_be_stopped_ends_alone() {
    if isolation::isolated() { return; }
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32; }
    for close in [false, true] {
        let mut part = Stats::new(Helper::fixture(false)).unwrap();
        part.sampler.start(0).unwrap();
        let reaped: Vec<bool> = part.sampler.children().into_iter().map(|pid| unsafe { kill(-pid, 9); waitpid(pid, &mut 0, 0) == pid }).collect();
        let stopped = if close { part.close(crate::parts::Close::End, 1, &mut Out::default()).map_err(|e| e.to_string()) } else { part.end(1); Ok(true) };
        let pending = part.sampler.pending();
        let stepped = part.step(2, &[], &mut Out::default()).map_err(|e| e.to_string());
        assert_eq!((reaped, stopped, pending, stepped), (vec![true; 3], Ok(true), false, Ok(())), "close: {close}");
    }
}

/// The old HostTraffic assertion belongs to the helper: a real worker that has not produced its read must not
/// hold the parts loop or its carrier's heartbeat (said at once for what the other end sends). The child leaves its actual stdout open without writing;
/// Sampler owns, polls and cancels it just as a blocked native disk read. Nothing manufactures a stats result.
#[test]
fn a_stalled_sample_does_not_hold_the_carrier_heartbeat() {
    if isolation::isolated() { return; }
    use crate::surface::Link;
    use std::{fs::File, io::Read, os::{fd::OwnedFd, unix::net::UnixStream}, process::Command, time::Instant};
    let mut command = Command::new("/bin/sleep");
    command.arg("30");
    let mut part = Stats::new(Helper::fixture(false)).unwrap();
    part.sampler = crate::stats::blocked(command, 5_000);
    assert!(part.sampler.pending());
    let mut parts = crate::surface::Reactor::new(vec![Box::new(part)], Peer::Ssh);
    let (local, mut peer) = UnixStream::pair().unwrap();
    peer.set_nonblocking(true).unwrap();
    let mut carrier = crate::surface::Pipe::new(File::from(OwnedFd::from(local.try_clone().unwrap())),
                                             File::from(OwnedFd::from(local)), None, true).unwrap();
    let start = Instant::now();
    let (mut bytes, mut taken) = (Vec::new(), 0u64);
    for now in [0, 1_000, 2_000, 3_000] {
        let ready = vec![(false, false); parts.descriptors().len()];
        let outgoing = parts.step(now, Vec::new(), &ready, |_| usize::MAX).unwrap();
        assert!(outgoing.is_empty(), "no sample came from the blocked worker");
        assert_eq!(parts.deadline(now), Some(5_000), "the worker is still pending");
        // The other end says something each second: the carrier says at once what it took (an idle carrier says nothing).
        let said = Envelope::Cancel(api::EnvelopeCancel { route: 0, call: 999 });
        let mut frame = Vec::new();
        messages::wire::sized(&mut frame, |out| said.write(out));
        std::io::Write::write_all(&mut peer, &frame).unwrap();
        taken += frame.len() as u64;
        assert_eq!(carrier.receive(now, &[(true, false)]).unwrap().unwrap(), vec![said]);
        let mut chunk = [0; 256];
        let n = peer.read(&mut chunk).expect("the carrier heartbeat leaves at once");
        bytes.extend_from_slice(&chunk[..n]);
        let envelopes = crate::surface::envelopes(&mut bytes).unwrap();
        assert!(bytes.is_empty());
        assert_eq!(envelopes.len(), 1);
        let Envelope::Notify(n) = &envelopes[0] else { panic!("not a heartbeat: {:?}", envelopes[0]) };
        assert_eq!(api::Notify::read(n.part, n.notify, &n.data),
                   Some(api::Notify::Ssh(notify::Ssh::Received(api::SshReceived { bytes: taken }))));
        assert_eq!(carrier.deadline(now), None, "nothing more to say");
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(1), "sampling never waits for the physical worker");
    let until = Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let ready = vec![(false, false); parts.descriptors().len()];
        let (done, _) = parts.close(crate::parts::Close::End, 3_001, &ready).unwrap();
        if done { break; }
        assert!(Instant::now() < until, "the cancelled worker must be reaped before end");
        std::thread::yield_now();
    }
    parts.end(3_001);
    parts.finish().unwrap();
}

/// A host's sends in pieces are kept by its route only while the route lasts (`route_ended`), and none outlive the
/// link (`end`): route numbers are never used again, so a kept one would stay for the helper's life.
#[test]
fn a_hosts_pieces_go_with_its_route_and_the_link() {
    if isolation::isolated() { return; }
    let reads = recorded();
    let envelope = |route, value: notify::Stats| {
        let value = api::Notify::Stats(value);
        let (part, notify) = value.id();
        Envelope::Notify(EnvelopeNotify { route, part, notify, data: value.encoded() })
    };
    let mut sent = State::default();
    let pieces: Vec<_> = sent.send(0, &statistics::encode(&reads[..2]), Recovery::Replace).into_iter().map(statistics::carry).collect();
    let mut part = Stats::new(Helper::fixture(false)).unwrap();
    for route in [3, 4] { part.heard(route, envelope(route, pieces[0].clone()), 0, &mut Out::default()); }
    assert_eq!(part.hosts.keys().copied().collect::<Vec<_>>(), vec![3, 4]);
    part.route_ended(3);
    assert_eq!(part.hosts.keys().copied().collect::<Vec<_>>(), vec![4]);
    part.end(0);
    assert!(part.hosts.is_empty());
}
