use super::*;

/// Slow connection mode (`local.output`) sets this helper's own and reaches each host route only once it is on (a host
/// that never heard it has it off, so recordings of sessions without it are unchanged), then on every change, and a
/// route that opens later hears it when it is on.
#[test]
fn slow_connection_mode_reaches_hosts_once_on_then_on_every_change() {
    let timing = crate::timing::Timing::default();
    let mut local = Local::new(timing.clone());
    let mut out = Out::default();
    out.routes = vec![(7, false)];
    let said = |local: &mut Local, out: &mut Out| -> Vec<(u64, bool)> {
        local.step(0, &[], out).unwrap();
        out.test_calls().into_iter().filter_map(|envelope| match envelope {
            Envelope::Call(c) if (c.part, c.command) == (commands::LocalOutput::PART, commands::LocalOutput::ID) =>
                Some((c.route, LocalOutputParams::decode(&c.params).unwrap().window)),
            _ => None,
        }).collect()
    };
    assert_eq!(said(&mut local, &mut out), [], "off, the default: no host hears it");
    let set = |local: &mut Local, out: &mut Out, call: u64, window: bool| {
        local.call(call, commands::LocalOutput::ID, &LocalOutputParams { window }.encoded(), 0, out);
        assert_eq!(out.test_take().unwrap(), [Envelope::Result(messages::api::EnvelopeResult { route: 0, call, outcome: Outcome::Ok(Vec::new()) })]);
    };
    set(&mut local, &mut out, 1, true);
    assert!(timing.window());
    assert_eq!(said(&mut local, &mut out), [(7, true)]);
    assert_eq!(said(&mut local, &mut out), [], "said once");
    out.routes.push((8, false));
    assert_eq!(said(&mut local, &mut out), [(8, true)], "a route opened later hears it while it is on");
    set(&mut local, &mut out, 2, false);
    assert!(!timing.window());
    assert_eq!(said(&mut local, &mut out), [(7, false), (8, false)], "back to off: every route that heard it on");
    assert_eq!(said(&mut local, &mut out), []);
    out.routes.push((9, false));
    assert_eq!(said(&mut local, &mut out), [], "a new route while it is off");
}
