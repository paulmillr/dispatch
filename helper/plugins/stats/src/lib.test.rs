use crate::*;
use messages::api::{StatsGetParams, StatsProcess, StatsProcesses};
use state::{Recovery, Replica, State};
#[path = "fixture.rs"]
mod fixture;
use fixture::recorded;

const GET: command::Stats = command::Stats::Get(StatsGetParams {});

fn secs(t: u64) -> Duration { Duration::from_secs(t) }

/// A client's sends over 3 h polled each second, the stats tab opened at 20 min and again at 3 h, as runs of
/// (first send, interval, sends): never opened counts as >= 1 h (every 5 min); after a get, at once, then every 1 s
/// for 5 min, every 10 s until 15 min, every minute until 1 h, then every 5 min (spec, "timings").
#[test]
fn schedule() {
    let mut schedule = Schedule::default();
    let mut runs: Vec<(u64, u64, usize)> = Vec::new();
    for t in 0..3 * 3600 + 60 {
        if [20 * 60, 3 * 3600].contains(&t) { schedule.apply(&GET, secs(t)) }
        if !schedule.poll(secs(t)) { continue }
        let every = (schedule.next() - secs(t)).as_secs();
        match runs.last_mut() {
            Some((_, last, count)) if *last == every => *count += 1,
            _ => runs.push((t, every, 1)),
        }
    }
    assert_eq!(runs, [(0, 300, 4), (1200, 1, 300), (1500, 10, 60), (2100, 60, 45), (4800, 300, 20), (10800, 1, 60)]);
    // A late poll sends once and counts from then; nothing more until the next is due.
    let mut late = Schedule::default();
    let polls: Vec<(bool, u64)> = [0, 2000, 2000, 2899, 2900].iter().map(|&t| (late.poll(secs(t)), late.next().as_secs())).collect();
    assert_eq!(polls, [(true, 300), (true, 2300), (false, 2300), (true, 3199), (false, 3199)]);
}

/// A get asks for a send now, but never sooner than the fastest interval (1 s) after the last send: a send sampled a few
/// ms after the previous one has rates over a window below the counters' resolution (a busy process at 0 %, another at
/// 148 %), and the last send is the current state the client already has (spec "Stats", "push only what the receiver
/// doesn't already have"). As (ms, get?, poll, next due ms): a background send, a get long after it, a get 6 ms after a
/// send, a get just before one was due anyway.
#[test]
fn a_get_never_makes_a_send_sooner_than_the_fastest_interval_after_the_last() {
    let mut schedule = Schedule::default();
    let steps: Vec<(u64, bool, bool, u64)> = [(0, false), (100_000, true), (100_500, false), (101_000, false), (101_006, true), (101_500, false),
        (102_000, false), (102_990, true), (103_000, false)].iter().map(|&(t, get)| {
        let now = Duration::from_millis(t);
        if get { schedule.apply(&GET, now) }
        (t, get, schedule.poll(now), schedule.next().as_millis() as u64)
    }).collect();
    assert_eq!(steps, [(0, false, true, 300_000), (100_000, true, true, 101_000), (100_500, false, false, 101_000), (101_000, false, true, 102_000),
        (101_006, true, false, 102_000), (101_500, false, false, 102_000), (102_000, false, true, 103_000), (102_990, true, false, 103_000),
        (103_000, false, true, 104_000)]);
}

/// The app's two lists of processes (Dispatch/Stats/HostStatisticsStore.swift `topCPU`, `topMemory`; its stats view
/// shows 3 of one as its metric is, Dispatch/Views/HostStatsView.swift): by CPU (a finite one only), by memory, the
/// higher first, then the lower pid.
fn lists(rows: &[StatsProcess]) -> (Vec<StatsProcess>, Vec<StatsProcess>) {
    let mut cpu: Vec<StatsProcess> = rows.iter().filter(|p| p.cpu.is_some_and(f64::is_finite)).cloned().collect();
    cpu.sort_by(|a, b| b.cpu.unwrap().total_cmp(&a.cpu.unwrap()).then(a.pid.cmp(&b.pid)));
    let mut memory = rows.to_vec();
    memory.sort_by(|a, b| b.rss.unwrap_or(0).cmp(&a.rss.unwrap_or(0)).then(a.pid.cmp(&b.pid)));
    cpu.truncate(SHOWN);
    memory.truncate(SHOWN);
    (cpu, memory)
}

/// Every recorded read keeps what the app shows: its top 3 by CPU, then its top 3 by memory not among them, `truncated`
/// as read; the app's lists read the same from what is kept as from every row.
#[test]
fn shown_is_what_the_app_shows() {
    let reads = recorded().into_iter().flatten().filter_map(|v| match v { notify::Stats::Processes(p) => Some(p), _ => None });
    for read in reads {
        let (cpu, memory) = lists(&read.rows);
        let rows = cpu.iter().cloned().chain(memory.iter().filter(|p| !cpu.contains(p)).cloned()).collect();
        let kept = shown(read.clone());
        assert_eq!(lists(&kept.rows), (cpu, memory));
        assert_eq!(kept, StatsProcesses { rows, truncated: read.truncated });
    }
}

/// Over UDP a send goes as state's Replace sends its value: a root, then every chunk. A big one (every recorded process
/// row in one read, with a sample and disks), its pieces in any order, gives back exactly the send. With any one of its
/// pieces lost: nothing, then the next send whole, then the lost piece late: nothing more. Whole notifications (a link
/// that loses nothing) are not pieces.
#[test]
fn pieces_give_back_whole_sends_or_nothing() {
    let recordings = recorded();
    let latest = |reads: &[notify::Stats], id: u16| reads.iter().rev().find(|v| Notify::Stats((*v).clone()).id().1 == id).cloned().unwrap();
    let rows = recordings.iter().flatten().filter_map(|v| match v { notify::Stats::Processes(p) => Some(p.rows.clone()), _ => None }).flatten().collect();
    let big = vec![latest(&recordings[0], 0), notify::Stats::Processes(StatsProcesses { rows, truncated: false }), latest(&recordings[0], 2)];
    let small: Vec<notify::Stats> = (0..3).map(|id| latest(&recordings[1], id)).collect();
    let mut sender = State::default();
    let [first, second] = [&big, &small].map(|send| sender.send(0, &encode(send), Recovery::Replace).into_iter().map(carry).collect::<Vec<_>>());
    assert!(first.len() > 2, "the big send takes several pieces");
    let heard = |replica: &mut Replica, piece: &notify::Stats| -> Vec<notify::Stats> {
        if !replica.apply(carried(piece.clone()).expect("a piece")) { return Vec::new() }
        decode(&replica.state().expect("a replica that became complete holds its state").bytes()).into_iter().map(|n| match Notify::read(n.part, n.notify, &n.data) {
            Some(Notify::Stats(value)) if n.route == 0 => value,
            other => panic!("not a stats notification on route 0: {other:?}"),
        }).collect()
    };
    let mut shuffled = first.clone();
    state::link::Rng(1).shuffle(&mut shuffled);
    let mut whole = Replica::default();
    assert_eq!(shuffled.iter().flat_map(|p| heard(&mut whole, p)).collect::<Vec<_>>(), big);
    for lost in 0..first.len() {
        let mut replica = Replica::default();
        let mut got: Vec<notify::Stats> = first.iter().enumerate().filter(|(i, _)| *i != lost).flat_map(|(_, p)| heard(&mut replica, p)).collect();
        got.extend(second.iter().flat_map(|p| heard(&mut replica, p)));
        got.extend(heard(&mut replica, &first[lost]));
        assert_eq!(got, small, "piece {lost} lost");
    }
    assert_eq!(small.iter().cloned().map(carried).collect::<Vec<_>>(), small.into_iter().map(Err).collect::<Vec<_>>());
}

#[test]
fn decode_discards_non_stats_and_nonzero_routes() {
    use messages::api::{Envelope, EnvelopeNotify};
    let sample = Notify::Stats(notify::Stats::Sample(Default::default()));
    let (stats_part, sample_id) = sample.id();
    let encoded = sample.encoded();
    let smuggled = Envelope::Notify(EnvelopeNotify { route: 0, part: stats_part + 1, notify: 0, data: vec![1, 2, 3] });
    let wrong_route = Envelope::Notify(EnvelopeNotify { route: 9, part: stats_part, notify: sample_id, data: encoded.clone() });
    let legit = Envelope::Notify(EnvelopeNotify { route: 0, part: stats_part, notify: sample_id, data: encoded.clone() });
    let mut bundle = Vec::new();
    for env in [&smuggled, &wrong_route, &legit] {
        messages::wire::sized(&mut bundle, |out| env.write(out));
    }
    let decoded = decode(&bundle);
    assert_eq!(decoded, vec![EnvelopeNotify { route: 0, part: stats_part, notify: sample_id, data: encoded }]);
}
