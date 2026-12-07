use super::*;

/// On a path where no queue ever forms (a pipe with no bottleneck), a window that keeps being used keeps growing:
/// never past the ceiling it is read at (growth there means nothing, and a window grown without bound overflows).
#[test]
fn bounded() {
    let mut pace = Pace::default();
    let (floor, ceiling) = (2400, 1 << 22);
    for round in 1..=2000u64 {
        let stamp = pace.stamp();
        pace.acked(round * 50, 1 << 16, stamp, Some(40), (floor, ceiling), true);
        assert!(pace.window <= ceiling, "round {round}: window {}", pace.window);
    }
    assert_eq!(pace.window(floor, ceiling), ceiling);
}
