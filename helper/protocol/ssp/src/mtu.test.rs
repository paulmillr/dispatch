use crate::mtu::*;

#[test]
fn an_idle_path_that_shrinks_must_confirm_the_base_again() {
    let mut mtu = Mtu::new(1200, 2400);
    mtu.sent(0, 0, 1000);
    mtu.acked(1, 0);
    mtu.sent(1, 1, 1000);
    mtu.acked(2, 1);
    for seq in 2..5 {
        let now = 600_002 + (seq - 2) * 1000;
        assert_eq!(mtu.probe(now), Some(2400));
        mtu.sent(now, seq, 1000);
    }
    assert_eq!((mtu.probe(603_002), mtu.budget()), (Some(1200), 1200));
}

#[test]
fn background_scaling_changes_existing_probe_and_search_deadlines() {
    let mut mtu = Mtu::new(1200, 2400);
    mtu.sent(10, 1, 1000);
    mtu.background(2);
    assert_eq!((mtu.deadline(), mtu.probe(1010)), (Some(2010), None));
    mtu.acked(20, 1);
    mtu.sent(20, 2, 1000);
    mtu.acked(30, 2);
    assert_eq!(mtu.deadline(), Some(1_200_030));
    mtu.background(1);
    assert_eq!(mtu.deadline(), Some(600_030));
}

#[test]
fn the_upper_bound_can_itself_be_too_large() {
    let mut mtu = Mtu::new(1200, 9600);
    for seq in 0..60 {
        let now = seq * 1000;
        if let Some(size) = mtu.probe(now) {
            mtu.sent(now, seq, 1000);
            if size <= 9000 { mtu.acked(now + 1, seq) }
        }
        if mtu.deadline().unwrap() > now + 1000 { break }
    }
    assert_eq!((mtu.budget(), mtu.deadline().unwrap() > 600_000), (9000, true));
}

#[test]
fn probes_confirm_sizes_and_retry_without_confusing_loss_with_mtu() {
    let mut mtu = Mtu::new(1200, 9600);
    let mut got = vec![mtu.budget()];
    assert_eq!(mtu.probe(0), Some(1200));
    mtu.sent(0, 0, 1000);
    mtu.acked(1, 0);
    for (seq, size) in [(1, 2400), (2, 4800), (3, 9600)] {
        assert_eq!(mtu.probe(seq * 10), Some(size));
        mtu.sent(seq * 10, seq, 1000);
        got.push(mtu.budget());
        mtu.acked(seq * 10 + 1, seq);
    }
    got.push(mtu.budget());
    assert_eq!(got, vec![1200, 1200, 2400, 4800, 9600]);
    assert_eq!(mtu.probe(600_030), None);
    assert_eq!(mtu.probe(600_031), Some(9600));
}

#[test]
fn retries_bound_search_and_black_holes_reset_the_path() {
    let mut mtu = Mtu::new(1200, 9600);
    let mut sizes = Vec::new();
    for seq in 0..100 {
        let now = seq * 1000;
        if let Some(size) = mtu.probe(now) {
            sizes.push(size);
            mtu.sent(now, seq, 1000);
            if size <= 1500 { mtu.acked(now + 1, seq); }
        }
        if mtu.deadline().is_some_and(|at| at > now + 1000) { break; }
    }
    assert_eq!((mtu.budget(), sizes), (1500, vec![1200, 2400, 2400, 2400, 1800, 1800, 1800, 1500, 1650, 1650, 1650]));
    mtu.lost(20_000, 1500);
    mtu.lost(20_001, 1500);
    assert_eq!(mtu.budget(), 1500);
    mtu.delivered(1500);
    mtu.lost(20_002, 1500);
    mtu.lost(20_003, 1500);
    mtu.lost(20_004, 1500);
    assert_eq!((mtu.budget(), mtu.probe(20_004)), (1200, Some(1200)));
    mtu.sent(20_004, 100, 1000);
    mtu.acked(20_005, 7); // A late ACK from the previous search cannot raise the new path.
    assert_eq!(mtu.budget(), 1200);
}
