use super::*;
use crate::udp::conn::CONFIG;

const RTT: Rtt = Rtt { srtt: 600.0, rto: 1200 };

/// Screens: a screen's few datagrams go at once (`SCREEN`, whatever was measured), more only within the window (before
/// anything is measured: two datagrams); keys and commands go whatever is in flight, below the hard cap.
#[test]
fn screens_wait_for_the_window_and_keys_do_not() {
    let mut flight = Flight::new(CONFIG);
    assert_eq!((flight.when(class::PANES), flight.when(class::INPUT)), (Some(0), Some(0)));
    for seq in 1..=SCREEN as u64 {
        assert_eq!(flight.when(class::PANES), Some(0), "datagram {seq} of a screen");
        flight.record(0, seq, 1200, true, class::PANES, vec![Item::Once]);
    }
    assert_eq!((flight.when(class::PANES), flight.when(class::INPUT)), (None, Some(0)));
    // An ack makes room again.
    flight.ack(600, (SCREEN as u64, 0), [(SCREEN as u64, SCREEN as u64)], RTT);
    assert_eq!(flight.when(class::PANES), Some(0));
}

/// A loss frees what the lost datagram took of the window: the next screen goes (the newest, never the lost one).
#[test]
fn a_loss_makes_room_for_the_next_screen() {
    let mut flight = Flight::new(CONFIG);
    let screen = SCREEN as u64;
    for seq in 1..=screen { flight.record(0, seq, 1200, true, class::PANES, vec![Item::Once]); }
    for seq in screen + 1..=screen + 3 { flight.record(1, seq, 40, true, class::INPUT, vec![Item::Once]); }
    assert_eq!(flight.when(class::PANES), None);
    let (delivered, lost) = flight.ack(601, (screen + 3, 0), [(screen + 1, screen + 3)], RTT);
    assert_eq!((delivered.len(), lost.len()), (3, SCREEN));
    assert_eq!((flight.inflight(), flight.when(class::PANES)), (0, Some(0)));
}

/// Screens that always have a newer one to send, over a 2 Mbit/s path with a deep queue at its bottleneck, losing
/// `loss` per million datagrams at random (not from the queue), its own round trip `rtt` ms until 60 s, then `after`:
/// the most queue they make there from `settle` ms after that to 120 s (ms), and what the path delivered then (bytes/s).
fn bottleneck(loss: u64, rtt: u64, after: u64, settle: u64) -> (u64, u64) {
    let mut flight = Flight::new(CONFIG);
    let mut random = crate::udp::fixture::Random::new(7);
    let (size, per) = (1250u64, 5u64); // a datagram takes 5 ms of the bottleneck: 250 bytes a millisecond
    let (mut seq, mut free, mut now) = (0u64, 0u64, 0u64);
    let mut pending: Vec<(u64, u64, u64, bool)> = Vec::new(); // (ack arrives, seq, sent, lost)
    let (mut queue, mut delivered) = (0u64, 0u64);
    while now < 120_000 {
        let path = if now < 60_000 { rtt } else { after };
        while flight.when(class::PANES).is_some_and(|at| at <= now) {
            seq += 1;
            flight.record(now, seq, size as usize, true, class::PANES, vec![Item::Once]);
            free = free.max(now) + per;
            pending.push((free + path, seq, now, random.chance(loss)));
            pending.sort();
        }
        // The next event: an ack, or the pace's next slot for a screen.
        let slot = flight.when(class::PANES).filter(|at| *at > now);
        if let Some(slot) = slot.filter(|slot| pending.first().is_none_or(|(at, ..)| slot < at)) {
            now = slot;
            continue;
        }
        let Some((at, acked, sent, lost)) = (!pending.is_empty()).then(|| pending.remove(0)) else {
            // Nothing in flight and no slot: a probe timeout's turn.
            now += 1;
            flight.expire(now, Rtt { srtt: path as f64, rto: 2 * path });
            continue;
        };
        now = at;
        if lost { flight.expire(now, Rtt { srtt: path as f64, rto: 2 * path }); continue; }
        flight.ack(now, (acked, 0), [(acked, acked)], Rtt { srtt: (at - sent) as f64, rto: 2 * (at - sent) });
        if now > 60_000 + settle {
            queue = queue.max(at - sent - path - per);
            delivered += size;
        }
    }
    (queue, delivered * 1000 / (60_000 - settle))
}

/// Without the window screens went at once up to the 3.6 MB cap: seconds of queue in front of every echo. With it
/// (pace.rs: what the path delivers times its own round trip, plus `QUEUE`, spread over the round trip) the queue is a
/// small part of the round trip once the rate is found, and the path stays used.
#[test]
fn screens_keep_little_queue_at_a_slow_bottleneck() {
    let (queue, rate) = bottleneck(0, 600, 600, 6000);
    assert!(queue <= 60 && rate >= 200_000, "queue {queue} ms, {rate} bytes/s of 250000");
}

/// Random loss (3 %: not the queue's) is not taken for congestion: the window keeps the path used, the queue small.
#[test]
fn random_loss_does_not_empty_the_path() {
    let (queue, rate) = bottleneck(30_000, 600, 600, 6000);
    assert!(queue <= 60 && rate >= 180_000, "queue {queue} ms, {rate} bytes/s of 250000");
}

/// The path's own round trip changes (a route change). Either way the old one is trusted until pace.rs measures it
/// again (every 10 s, `TRUST`, after two round trips of drain). Shorter: until then the old window makes a queue;
/// after it the queue is small again. Longer: until then the longer round trip looks like a queue and the window is
/// cut; after it the new path's rate is found again, by a quarter a round (a dozen seconds at 600 ms).
#[test]
fn the_window_follows_a_changed_round_trip() {
    for (before, after) in [(600, 150), (150, 600)] {
        let (queue, rate) = bottleneck(0, before, after, 25_000);
        assert!(queue <= 60 && rate >= 180_000, "{before} -> {after} ms: queue {queue} ms, {rate} bytes/s of 250000");
    }
}

/// A datagram a probe timeout gave up (its ack still on the way: a path slower than the timeout) is delivered by its
/// late ack, and its loss is taken back: the recent loss does not read lost what arrived.
#[test]
fn a_late_ack_delivers_what_a_probe_timeout_gave_up() {
    let mut flight = Flight::new(CONFIG);
    let item = Item::Stream { object: 0, kind: 4, start: 0, end: 10 };
    flight.record(0, 1, 100, true, class::INPUT, vec![item.clone()]);
    let rtt = Rtt { srtt: 100.0, rto: 200 };
    let at = flight.probe_at(rtt).unwrap();
    assert_eq!((flight.expire(at, rtt), flight.loss()), (vec![item.clone()], 1));
    flight.record(at, 2, 100, true, class::INPUT, vec![item.clone()]);
    let (delivered, lost) = flight.ack(at + 10, (1, 0), [(1, 1)], rtt);
    assert_eq!((delivered, lost, flight.loss(), flight.counts.0, flight.counts.1), (vec![item.clone()], vec![], 0, 1, 0));
    // Its resent copy acknowledged too: delivered again (the stream takes each byte once), counted once more.
    assert_eq!(flight.ack(at + 20, (2, 0), [(2, 2)], rtt).0, vec![item]);
    assert_eq!((flight.inflight(), flight.counts.0, flight.counts.1), (0, 2, 0));
}

/// The probe timeout follows the path's own timeout past a second (a 2 s round trip: no datagram is given up before
/// its ack can come), while its backoff stays within a second on faster paths (an outage is probed every second).
#[test]
fn the_probe_timeout_follows_a_slow_path_and_backs_off_within_a_second_on_a_fast_one() {
    let mut flight = Flight::new(CONFIG);
    flight.record(0, 1, 100, true, class::FILES, vec![Item::Once]);
    let slow = Rtt { srtt: 2000.0, rto: 2400 };
    assert_eq!(flight.pto(slow), 2400 + CONFIG.ack_delay);
    let fast = Rtt { srtt: 100.0, rto: 200 };
    flight.probes = 5;
    assert_eq!((flight.pto(fast), flight.pto(slow)), (CONFIG.probe.1, 2400 + CONFIG.ack_delay));
}
