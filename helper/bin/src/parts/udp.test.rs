use super::*;
use messages::api::{UdpOpenParams, UdpServer};

/// An epoch this connection's own udp.open was issued is kept with the grant that call was admitted under, once, and only
/// that epoch of that server; a client with no grant (the app's own helper) keeps none, nor does a call that failed.
#[test]
fn an_epoch_its_own_udp_open_was_issued_keeps_the_grant_it_was_admitted_under() {
    let grant = BTreeSet::from(["shell.lifecycle".to_owned(), "udp".to_owned()]);
    let issued = |grant: Option<BTreeSet<String>>, result: std::io::Result<Done>| {
        let mut udp = Udp::default();
        let mut out = Out::default();
        *out.permissions.borrow_mut() = grant;
        udp.call(5, commands::UdpOpen::ID, &UdpOpenParams::default().encoded(), 0, &mut out);
        udp.finish(Some(5), None, Some(result), &mut out);
        [(60001, 2), (60001, 2), (60001, 3), (60002, 2)].map(|at| udp.issued(at))
    };
    let server = |epoch| Ok(Done::Open(UdpServer { port: 60001, key: vec![7; 16], epoch }));
    assert_eq!(issued(Some(grant.clone()), server(Some(2))), [Some(grant), None, None, None]);
    assert_eq!(issued(None, server(Some(2))), [None, None, None, None]);
    assert_eq!(issued(Some(BTreeSet::new()), Err(std::io::Error::other("no server"))), [None, None, None, None]);
}
