use super::*;

const CONFIG: Config = Config { silence: 100, retry: (10, 40), probes: 2 };

fn state(route: &Roam<u8>) -> (u8, Vec<u8>, Option<u64>) {
    (*route.peer(), route.destinations().copied().collect(), route.deadline())
}

#[test]
fn silence_backoff_and_authentication() {
    let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, 0);
    assert_eq!((state(&route), route.resolve(99)), ((1, vec![1], Some(100)), None));
    let (id, name) = route.resolve(100).unwrap();
    assert_eq!((id, name), (1, "host.example"));
    assert_eq!((state(&route), route.resolve(1000)), ((1, vec![1], None), None));
    route.resolved(101, id, [1, 2, 2, 3, 4]);
    assert_eq!(state(&route), (1, vec![1, 2, 3], Some(111)));
    assert!(!route.receive(102, &2, false));
    assert!(!route.receive(103, &4, true));
    assert_eq!(state(&route), (1, vec![1, 2, 3], Some(111)));
    let id = route.resolve(111).unwrap().0;
    route.resolved(112, id, []);
    assert_eq!(state(&route), (1, vec![1, 2, 3], Some(132)));
    let id = route.resolve(132).unwrap().0;
    route.resolved(133, id, [2]);
    assert_eq!(state(&route), (1, vec![1, 2, 3], Some(173)));
    assert!(route.receive(134, &2, true));
    route.resolved(135, id, [3]);
    assert!(!route.receive(136, &1, true));
    assert_eq!(state(&route), (2, vec![2], Some(234)));
    let id = route.resolve(234).unwrap().0;
    route.resolved(235, id, [3]);
    assert_eq!(state(&route), (2, vec![2, 3], Some(245)));
}

#[test]
fn healthy_contact_cancels_stale_dns() {
    let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, 0);
    for now in (50..500).step_by(50) {
        assert_eq!(route.resolve(now), None);
        assert!(!route.receive(now, &1, true));
        assert_eq!(state(&route), (1, vec![1], Some(now + 100)));
    }
    let old = route.resolve(550).unwrap().0;
    route.receive(551, &1, true);
    let new = route.resolve(651).unwrap().0;
    route.resolved(652, old, [2]);
    assert_eq!(state(&route), (1, vec![1], None));
    route.resolved(653, new, [3]);
    assert_eq!(state(&route), (1, vec![1, 3], Some(663)));
    route.receive(654, &1, true);
    route.resolved(655, new, [2]);
    assert_eq!(state(&route), (1, vec![1], Some(754)));
}

#[test]
fn flapping_answers_keep_the_current_destination_and_bound_probes() {
    let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, 0);
    for (now, answers, expected) in [
        (100, vec![1, 2], vec![1, 2]),
        (111, vec![3, 1, 3, 4, 5], vec![1, 3, 4]),
        (132, vec![1], vec![1, 3, 4]),
        (173, vec![2, 1], vec![1, 2, 3]),
    ] {
        let id = route.resolve(now).unwrap().0;
        route.resolved(now + 1, id, answers);
        assert_eq!(route.destinations().copied().collect::<Vec<_>>(), expected);
        assert!(!route.receive(now + 2, &2, false));
    }
    assert!(route.receive(175, &2, true));
    assert_eq!(state(&route), (2, vec![2], Some(275)));
}

#[test]
fn literal_endpoints_never_resolve() {
    for address in ["192.0.2.1:60001", "[2001:db8::1]:60001", "[fe80::1%3]:60001"] {
        let mut route = Roam::new(CONFIG, None, address, 0);
        for now in [0, 100, 1000, u64::MAX] {
            assert_eq!(route.resolve(now), None);
            assert_eq!((route.peer(), route.destinations().copied().collect::<Vec<_>>(), route.deadline()),
                (&address, vec![address], None));
        }
    }
}

#[test]
fn roaming_retains_delayed_replies() {
    for answers in [vec![], vec![1], vec![1, 1], vec![3, 1, 3]] {
        let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, 0);
        for (now, addresses) in [(100, vec![1]), (110, vec![2]), (130, answers.clone()), (170, vec![1])] {
            let id = route.resolve(now).unwrap().0;
            route.resolved(now, id, addresses);
        }
        // A reply to the probe sent before the last two DNS completions is still in flight.
        assert!(!route.receive(171, &2, false));
        assert!(route.receive(172, &2, true), "later answer: {answers:?}");
        assert_eq!(state(&route), (2, vec![2], Some(272)));
    }
}

#[test]
fn newest_answers_evict_only_when_capacity_requires_it() {
    let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, 0);
    for (now, answers, expected, due) in [
        (100, vec![2, 3], vec![1, 2, 3], 110),
        (110, vec![3, 3, 1], vec![1, 3, 2], 130),
        (130, vec![4], vec![1, 4, 3], 170),
        (170, vec![], vec![1, 4, 3], 210),
    ] {
        let id = route.resolve(now).unwrap().0;
        route.resolved(now, id, answers);
        assert_eq!(state(&route), (1, expected, Some(due)));
    }
    assert!(!route.receive(171, &2, true));
    assert_eq!(state(&route), (1, vec![1, 4, 3], Some(210)));
    assert!(route.receive(172, &3, true));
    assert_eq!(state(&route), (3, vec![3], Some(272)));
}

#[test]
fn invalid_policy_is_an_assertion_and_time_arithmetic_saturates() {
    for config in [
        Config { silence: 0, ..CONFIG }, Config { retry: (0, 40), ..CONFIG },
        Config { retry: (40, 10), ..CONFIG }, Config { probes: 0, ..CONFIG },
    ] {
        assert!(std::panic::catch_unwind(|| Roam::new(config, Some("host.example".into()), 1, 0)).is_err());
    }
    let mut route = Roam::new(CONFIG, Some("host.example".into()), 1, u64::MAX - 1);
    assert_eq!(state(&route), (1, vec![1], Some(u64::MAX)));
    let id = route.resolve(u64::MAX).unwrap().0;
    route.resolved(u64::MAX, id, [2]);
    assert_eq!(state(&route), (1, vec![1, 2], Some(u64::MAX)));
}
