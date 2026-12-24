use super::*;

#[test]
fn complete_receive_records_distinguish_authentication_freshness_and_selection() {
    let old = "192.0.2.2:60001".parse().unwrap();
    let new = "[2001:db8::2]:60001".parse().unwrap();
    let mut out = Vec::new();
    for event in [
        Received { at: 1, from: new, seq: None, authenticated: false, fresh: false, peer: old, moved: false, number: 0 },
        Received { at: 2, from: new, seq: Some(7), authenticated: true, fresh: true, peer: new, moved: true, number: 3 },
        Received { at: 3, from: old, seq: Some(6), authenticated: true, fresh: false, peer: new, moved: false, number: 3 },
    ] { receive(&mut out, event).unwrap(); }
    assert_eq!(String::from_utf8(out).unwrap(), concat!(
        "{\"event\":\"receive\",\"at_ms\":1,\"from\":\"[2001:db8::2]:60001\",\"seq\":null,\"authenticated\":false,\"fresh\":false,\"peer\":\"192.0.2.2:60001\",\"moved\":false,\"state\":0}\n",
        "{\"event\":\"receive\",\"at_ms\":2,\"from\":\"[2001:db8::2]:60001\",\"seq\":7,\"authenticated\":true,\"fresh\":true,\"peer\":\"[2001:db8::2]:60001\",\"moved\":true,\"state\":3}\n",
        "{\"event\":\"receive\",\"at_ms\":3,\"from\":\"192.0.2.2:60001\",\"seq\":6,\"authenticated\":true,\"fresh\":false,\"peer\":\"[2001:db8::2]:60001\",\"moved\":false,\"state\":3}\n",
    ));
}
