use super::*;
use std::net::Ipv4Addr;
use std::ops::ControlFlow;

/// DISPATCH_TRANSPORT's values: `auto` (also unset), `ssh` and `udp` name theirs, anything else is refused.
#[test]
fn the_mode_reads_its_three_values() {
    let got = [None, Some("auto"), Some("ssh"), Some("udp"), Some("UDP")].map(|value| Mode::read(value.map(std::ffi::OsStr::new)));
    assert_eq!(got, [Ok(Mode::Auto), Ok(Mode::Auto), Ok(Mode::Ssh), Ok(Mode::Udp), Err("DISPATCH_TRANSPORT must be auto, ssh or udp when set".to_string())]);
}

/// Each mode for each host a login (the app's direct one, a pane's typed one: both decide through `Trying::new`) can
/// reach: UDP tried where ssh reached it, ssh's channel when a pipe is asked for, ssh goes through a hop or it cannot
/// tell where ssh connects, and why; `ssh` never tries; `udp` refuses ssh's channel except by design (multi-hop).
#[test]
fn each_mode_decides_where_a_host_goes() {
    let peer = Ok(IpAddr::from(Ipv4Addr::LOCALHOST));
    let hosts = [(None, peer.clone()), (Some(false), peer.clone()), (Some(true), peer.clone()), (None, Err(MULTIHOP.to_string())), (None, Err("ssh -G failed".to_string()))];
    let got = [Mode::Auto, Mode::Ssh, Mode::Udp].map(|mode| hosts.clone().map(|(pipe, peer)| mode.udp(pipe, peer).map_err(|e| e.to_string())));
    let (udp, ssh, hop, unknown) = (Ok(Ok(peer.unwrap())), Ok(Err(None)), Ok(Err(Some(MULTIHOP.to_string()))), Ok(Err(Some("ssh -G failed".to_string()))));
    assert_eq!(got, [
        [udp.clone(), udp.clone(), ssh.clone(), hop.clone(), unknown],
        [ssh.clone(), ssh.clone(), ssh.clone(), ssh.clone(), ssh.clone()],
        [udp.clone(), udp, Err("UDP required: pipe was requested".into()), hop, Err("UDP required: ssh -G failed".into())],
    ]);
}

/// UDP that does not come up after udp.open was asked: its stream's setup failed (the socket, the key: d3a9f02d's
/// class, where the iPhone's socket option was Unsupported), the server refused, nothing answered, nothing came back.
/// Each falls back to ssh's channel with its reason, and is the error when UDP is required.
#[test]
fn udp_that_does_not_come_up_falls_back_or_is_the_error() {
    use messages::api::UdpServer;
    let server = |key: Vec<u8>| {
        let mut bytes = Vec::new();
        commands::UdpOpen::write_result(&UdpServer { port: 9, key, epoch: Some(1) }, &mut bytes);
        Some(Outcome::Ok(bytes))
    };
    let cases = [("bad key", server(vec![7; 3])), ("udp.open: no port", Some(Outcome::Error("no port".into()))),
        ("udp.open did not reply", None), ("udp blocked", server(vec![7; 16]))];
    let settled = |mode: Mode, outcome: &Option<Outcome>| {
        let (control, _host) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut control = crate::surface::pipe(control).unwrap();
        let trying = Trying::new(&mut control, 0, 0, None, Ok(Ipv4Addr::LOCALHOST.into()), None).unwrap().unwrap();
        let mut trying = Trying { mode, ..trying };
        if let Some(outcome) = outcome { trying.answer(&EnvelopeResult { route: 0, call: OWN, outcome: outcome.clone() }, 0); }
        match trying.settle(&mut control, u64::MAX / 2) {
            Ok(ControlFlow::Break((None, why))) => Ok(why),
            Ok(_) => Err("still on UDP".to_string()),
            Err(error) => Err(error.to_string()),
        }
    };
    let got = [Mode::Auto, Mode::Udp].map(|mode| cases.iter().map(|(_, outcome)| settled(mode, outcome)).collect::<Vec<_>>());
    let auto: Vec<Result<Option<String>, String>> = cases.iter().map(|(why, _)| Ok(Some(why.to_string()))).collect();
    let udp: Vec<Result<Option<String>, String>> = cases.iter().map(|(why, _)| Err(format!("UDP required: {why}"))).collect();
    assert_eq!(got, [auto, udp]);
}

/// The stream breaking while UDP comes up (an authenticated datagram whose envelopes do not read: a host of another
/// version) is UDP not coming up too: auto falls back to ssh's channel with why, udp is the error.
#[test]
fn a_stream_that_breaks_while_udp_comes_up_falls_back_or_is_the_error() {
    use crate::udp::{Lanes, key::Key, way::Way, conn};
    use messages::api::UdpServer;
    let settled = |mode: Mode| {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let (control, _host) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut control = crate::surface::pipe(control).unwrap();
        let trying = Trying::new(&mut control, 0, 0, None, Ok(Ipv4Addr::LOCALHOST.into()), None).unwrap().unwrap();
        let mut trying = Trying { mode, ..trying };
        let mut bytes = Vec::new();
        commands::UdpOpen::write_result(&UdpServer { port: socket.local_addr().unwrap().port(), key: vec![7; 16], epoch: Some(1) }, &mut bytes);
        trying.answer(&EnvelopeResult { route: 0, call: OWN, outcome: Outcome::Ok(bytes) }, 0);
        trying.step(0, &[]);
        // The server hears the hello and answers with an envelope longer than a link carries (surface.rs LIMIT).
        let mut server = Lanes::new(Way::udp(Key([7; 16]), ssp::transport::Role::Server, conn::CONFIG, None).unwrap(), false);
        let mut buffer = vec![0; 65536];
        let (size, from) = socket.recv_from(&mut buffer).unwrap();
        server.open(0, &buffer[..size]).unwrap();
        server.push(Envelope::Result(EnvelopeResult { route: 0, call: 1, outcome: Outcome::Ok(vec![0; crate::surface::LIMIT as usize + 1]) }));
        for datagram in server.datagrams(0).unwrap() { socket.send_to(&datagram, from).unwrap(); }
        let fd = trying.descriptors()[0].0.host().unwrap();
        crate::io::wait(&[(fd, false)], Some(5000));
        trying.step(0, &[(true, false)]);
        match trying.settle(&mut control, 0) {
            Ok(ControlFlow::Break((None, why))) => Ok(why),
            Ok(ControlFlow::Break((Some(_), _))) => Err("UDP came up".to_string()),
            Ok(ControlFlow::Continue(_)) => Err("still trying".to_string()),
            Err(error) => Err(error.to_string()),
        }
    };
    let why = "the link's envelopes do not read";
    assert_eq!([Mode::Auto, Mode::Udp].map(settled), [Ok(Some(why.to_string())), Err(format!("UDP required: {why}"))]);
}

/// A server that names no epoch would have this side start at epoch one again under the same key (its nonces
/// again): it is refused, never dialled.
#[test]
fn a_server_without_an_epoch_is_refused() {
    let server = UdpServer { port: 9, key: vec![7; 16], epoch: None };
    assert!(connect(&server, IpAddr::from(Ipv4Addr::LOCALHOST)).is_err_and(|error| error.to_string().contains("epoch")));
}

#[test]
fn zero_server_port_is_refused_before_connecting() {
    let server = UdpServer { port: 0, key: vec![7; 16], epoch: Some(1) };
    assert_eq!(connect(&server, Ipv4Addr::LOCALHOST.into()).err().unwrap().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn udp_respects_a_requested_port_range_on_loopback() {
    let (control, _host) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut control = crate::surface::pipe(control).unwrap();
    let mut attempt = Trying::new(&mut control, 0, 0, None, Ok(Ipv4Addr::LOCALHOST.into()), None).unwrap().unwrap().ports(62000..=62010);
    let server = UdpServer { port: 9, key: vec![7; 16], epoch: Some(1) };
    attempt.answer(&EnvelopeResult { route: 0, call: OWN, outcome: Outcome::Ok(server.encoded()) }, 0);
    assert!(attempt.refused() && attempt.stream.is_none());
}
