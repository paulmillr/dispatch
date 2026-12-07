use crate::timing::Timing;

/// The former app clock assertion belongs to the helper now: one shared timing setting changes an already
/// scheduled statistics wait, while protocol timestamps remain relative to the helper's start (no app grid).
#[test]
fn statistics_waits_end_on_the_shared_clock() {
    use std::time::Duration;
    let timing = Timing::default();
    let waiting = timing.clone();
    let mut stats = statistics::Schedule::default();
    stats.apply(&messages::api::command::Stats::Get(messages::api::StatsGetParams {}), Duration::from_millis(300));
    assert!(stats.poll(Duration::from_millis(300)));
    let due = u64::try_from(stats.next().as_millis()).unwrap();
    assert_eq!(due, 1_300);
    assert_eq!(waiting.deadline(300, due), 1_300);
    timing.set(true);
    assert_eq!(waiting.deadline(300, due), 2_300, "a pending statistics wait consults the shared low-power setting");
    assert_eq!(waiting.deadline(300, 300), 300, "interactive work stays immediate");
    timing.set(false);
    assert_eq!(waiting.deadline(300, due), 1_300);
}

/// Spec Stats timings replace the removed app/AC-adapter sampler: every helper uses the same cadence since
/// stats.get, and low-power mode halves every rate, on either side of each boundary.
#[test]
fn statistics_sampling_follows_the_spec_and_low_power_halves_its_rate() {
    use std::time::Duration;
    let get = messages::api::command::Stats::Get(messages::api::StatsGetParams {});
    let timing = Timing::default();
    let mut unopened = statistics::Schedule::default();
    assert!(unopened.poll(Duration::ZERO));
    assert_eq!(unopened.next(), Duration::from_secs(300));
    for (now, period) in [(0, 1_000), (299_999, 1_000), (300_000, 10_000), (899_999, 10_000),
                          (900_000, 60_000), (3_599_999, 60_000), (3_600_000, 300_000)] {
        let mut stats = statistics::Schedule::default();
        stats.apply(&get, Duration::ZERO);
        assert!(stats.poll(Duration::from_millis(now)));
        let due = u64::try_from(stats.next().as_millis()).unwrap();
        assert_eq!(due - now, period, "cadence at {now} ms");
        timing.set(false);
        assert_eq!(timing.deadline(now, due), now + period);
        timing.set(true);
        assert_eq!(timing.deadline(now, due), now + 2 * period);
    }
}

#[test]
fn every_period_consults_one_shared_factor_and_the_measured_timeout() {
    let timing = Timing::default();
    let other = timing.clone();
    let sample = || {
        let mut resend = state::Resend::default();
        other.resend(&mut resend);
        (other.period(1000), other.period(0), resend.rto, resend.factor)
    };
    let mut got = vec![sample()];
    timing.set(true);
    got.push(sample());
    timing.observe(Some(125));
    got.push(sample());
    timing.set(false);
    got.push(sample());
    assert_eq!(got, vec![(1000, 0, None, 1), (2000, 0, None, 2), (2000, 0, Some(125), 2), (1000, 0, Some(125), 1)]);
}
