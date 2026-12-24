use super::net::*;

#[test]
fn bandwidth_is_serial_per_direction_and_delay_is_not_serial() {
    let bytes = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>().to_vec();
    let flow = Flow { delay: 75_000_000, rate: 1_600_000, loss: 0 };
    let mut net = Net::new([flow; 2], 1);
    // Ethernet + IPv4 + UDP headers: netem's rate includes Ethernet (tc-netem(8), PACKETOVERHEAD).
    let wire = ((bytes.len() + 14 + 20 + 8) as u64 * 8 * 1_000_000_000).div_ceil(flow.rate);
    net.push(0, End::Parent, bytes.clone());
    net.push(0, End::Parent, bytes.clone());
    net.push(0, End::Child, bytes.clone());
    let at = flow.delay + wire;
    assert_eq!((net.deadline(), net.take(at - 1)), (Some(at), vec![]));
    assert_eq!(net.take(at), vec![
        Packet { from: End::Parent, sent: 0, queue: 0, wire, arrival: at, bytes: bytes.clone() },
        Packet { from: End::Child, sent: 0, queue: 0, wire, arrival: at, bytes: bytes.clone() },
    ]);
    assert_eq!(net.take(at + wire), vec![Packet { from: End::Parent, sent: 0, queue: wire, wire, arrival: at + wire, bytes }]);
    assert_eq!(net.deadline(), None);
}

#[test]
fn loss_is_seeded_and_never_changes_a_delivered_datagram() {
    let source = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let mut reports = Vec::new();
    for seed in [1, 1, 2] {
        let mut net = Net::new([Flow { delay: 20_000_000, rate: 0, loss: 100_000 }; 2], seed);
        for bytes in source.repeat(32).chunks(128) { net.push(0, End::Parent, bytes.to_vec()); }
        let packets = net.take(u64::MAX);
        assert!(packets.iter().all(|p| source.repeat(32).chunks(128).any(|bytes| p.bytes == bytes)));
        assert!(net.counts[0].lost > 0 && net.counts[0].lost < net.counts[0].sent);
        assert_eq!(packets.len() as u64 + net.counts[0].lost, net.counts[0].sent);
        reports.push((packets, net.counts));
    }
    assert_eq!(reports[0], reports[1]);
    assert_ne!(reports[0], reports[2]);
}
