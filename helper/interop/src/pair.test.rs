//! Our server role against a client that models a stock one (Dispatch's terminal with a stock client's rules), in
//! memory: the server's terminal takes real program output (helper/term/fixtures/*.stream: TUIs with an alternate
//! screen, wide characters and clusters, resizes), with more resizes and a lossy link; after every piece, once the
//! datagrams settle, the client shows exactly the server's screen as a stock client can show it.

use crate::screen::{Grid, Screen, grid};
use ssp::mosh::{Client, Key, Server};
use term::{Target, degrade};

/// (kind, words, bytes) per record of a term stream: `out N` and the like carry N bytes.
fn stream(name: &str) -> Vec<(String, Vec<String>, Vec<u8>)> {
    let data = std::fs::read(format!("{}/../term/fixtures/{name}.stream", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        let end = at + data[at..].iter().position(|&b| b == b'\n').unwrap();
        let mut words: Vec<String> = String::from_utf8_lossy(&data[at..end]).split(' ').map(String::from).collect();
        let kind = words.remove(0);
        at = end + 1;
        let count = if matches!(kind.as_str(), "out" | "in" | "text") { words[0].parse().unwrap() } else { 0 };
        out.push((kind, words, data[at..at + count].to_vec()));
        at += count + usize::from(count > 0);
    }
    out
}

/// xorshift64*: the same run every time.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
    }
}

struct Pair {
    server: Server<Screen, u8>,
    client: Client<Screen>,
    now: u64,
    rng: Rng,
}

impl Pair {
    /// What the client should show: the server's screen as a stock client can.
    fn wanted(&mut self) -> Grid {
        grid(&degrade(&self.server.screen(self.now).term().snapshot(), &Target::MOSH, &term::Colors::default().palette))
    }

    /// Datagrams both ways (each lost one time in eight), the clock moving to the next deadline, until the client
    /// shows what it should or many rounds passed; whether it does.
    fn settle(&mut self) -> bool {
        let wanted = self.wanted();
        for _ in 0..200 {
            if self.client.screen().grid() == wanted {
                return true;
            }
            let next = [self.server.deadline(self.now), self.client.deadline(self.now)].into_iter().flatten().min();
            self.now = next.unwrap_or(self.now + 100).max(self.now + 1);
            let (mut down, mut up) = (Vec::new(), Vec::new());
            self.server.send(self.now, &mut down).unwrap();
            for d in down.iter().filter(|_| self.rng.below(8) > 0) {
                let _ = self.client.receive(self.now, false, d);
            }
            self.client.send(self.now, &mut up).unwrap();
            for d in up.iter().filter(|_| self.rng.below(8) > 0) {
                let _ = self.server.receive(self.now, 0, false, d, &mut Vec::new());
            }
        }
        self.client.screen().grid() == wanted
    }
}

#[test]
fn a_client_with_stock_rules_shows_what_our_server_draws() {
    let (mut found, mut wanted) = (Vec::new(), Vec::new());
    for name in ["claude", "codex", "shell", "yes", "wide", "resize"] {
        let records = stream(name);
        let (cols, rows) = records.iter().find(|r| r.0 == "size").map(|r| (r.1[0].parse().unwrap(), r.1[1].parse().unwrap())).unwrap();
        let key = Key([9; 16]);
        let mut pair = Pair {
            server: Server::new(&key, Screen::server(cols, rows), 0, 1).unwrap(),
            client: Client::new(&key, Screen::client(cols, rows), (cols, rows), 0, 2).unwrap(),
            now: 0,
            rng: Rng(name.len() as u64 + 1),
        };
        let mut wrong = Vec::new();
        for (piece, (kind, words, bytes)) in records.iter().enumerate() {
            let now = pair.now;
            match kind.as_str() {
                "out" => drop(pair.server.screen(now).term_mut().feed(bytes)),
                "size" => drop(pair.server.screen(now).term_mut().resize(words[0].parse().unwrap(), words[1].parse().unwrap())),
                _ => continue,
            }
            if pair.rng.below(40) == 0 {
                let (c, r) = (20 + pair.rng.below(120) as u16, 5 + pair.rng.below(45) as u16);
                drop(pair.server.screen(now).term_mut().resize(c, r));
            }
            if !pair.settle() {
                wrong.push(piece);
            }
        }
        found.push((name, wrong));
        wanted.push((name, vec![]));
    }
    assert_eq!(found, wanted);
}

/// Scrolling output (`seq 1 20000 | sed s/^/n0-/`, a screenful of new numbers every 20 ms) over a link with 20 ms each
/// way, one server datagram lost mid-stream. Stock mosh-server makes each message during such output from the state
/// the client acknowledged (bed recordings: 63 of 63 in 12 damage runs, no message the client could not use), so the
/// next message after a lost one brings the client up to date. Ours must catch up as soon: within the next send
/// interval and the link's delay, not after a retransmission timeout.
#[test]
fn scrolling_output_catches_up_at_the_next_message_after_a_loss() {
    let key = Key([9; 16]);
    let mut server: Server<Screen, u8> = Server::new(&key, Screen::server(120, 40), 0, 1).unwrap();
    let mut client = Client::new(&key, Screen::client(120, 40), (120, 40), 0, 2).unwrap();
    let newest = |screen: &Screen| {
        let rows = screen.grid().rows.into_iter().map(|row| row.into_iter().map(|cell| cell.0).collect::<String>());
        rows.filter_map(|row| row.trim_end().strip_prefix("n0-")?.parse::<u64>().ok()).max().unwrap_or(0)
    };
    // (arrival, to the server, datagram)
    let (mut wire, mut line, mut sends, mut lost) = (Vec::<(u64, bool, Vec<u8>)>::new(), 1, 0, None::<(u64, u64)>);
    let mut caught = None;
    for now in 0..3000 {
        // Typing first (a key every 60 ms, echoed), so both sides measure the round trip; then the output.
        if now < 1200 && now % 60 == 0 {
            client.keys(now, b"x");
        }
        if (1500..1700).contains(&now) && now % 20 == 0 {
            let text: String = (line..line + 2777).map(|i| format!("n0-{i}\r\n")).collect();
            line += 2777;
            drop(server.screen(now).term_mut().feed(text.as_bytes()));
        }
        for (_, up, d) in wire.extract_if(.., |w| w.0 == now) {
            if up {
                let mut items = Vec::new();
                let _ = server.receive(now, 0, false, &d, &mut items);
                for item in items {
                    if let ssp::mosh::Item::Bytes(b) = item {
                        drop(server.screen(now).term_mut().feed(&b));
                    }
                }
            } else {
                let _ = client.receive(now, false, &d);
            }
        }
        let mut out = Vec::new();
        server.send(now, &mut out).unwrap();
        for d in out {
            sends += u32::from(now >= 1500);
            if sends == 3 && lost.is_none() {
                lost = Some((now, line - 1));
                continue;
            }
            wire.push((now + 20, false, d));
        }
        let mut out = Vec::new();
        client.send(now, &mut out).unwrap();
        wire.extend(out.into_iter().map(|d| (now + 20, true, d)));
        if let (Some((at, shown)), None) = (lost, caught) {
            if newest(client.screen()) >= shown {
                caught = Some(now - at);
            }
        }
    }
    // The next send: a send interval (half the smoothed round trip, 20 ms at least) after the lost one; then the
    // collection delay (8 ms) and the link (20 ms).
    let ((at, shown), late, interval) = (lost.unwrap(), caught.unwrap(), (server.rtt().0 / 2.0).ceil().max(20.0) as u64);
    assert!(late <= interval + 8 + 20, "lost at {at} ms (line {shown}): the client showed it {late} ms later (interval {interval} ms)");
}

/// Queue the new server's reply across later DNS completions. Its delivery is independent of the latest answers,
/// as recv_from is in the client driver; screen convergence alone does not prove that subsequent input is routed.
#[test]
fn roaming_retains_delayed_replies() {
    use ssp::{mosh::Item, roam::Config};
    use std::net::SocketAddr;
    let old: SocketAddr = "192.0.2.2:60001".parse().unwrap();
    let new: SocketAddr = "203.0.113.2:60001".parse().unwrap();
    let absent: SocketAddr = "203.0.113.9:60001".parse().unwrap();
    let output = stream("shell");
    for answers in [vec![old], vec![], vec![absent]] {
        let key = Key([9; 16]);
        let mut server: Server<Screen, ()> = Server::new(&key, Screen::server(80, 24), 0, 1).unwrap();
        let mut client = Client::new(&key, Screen::client(80, 24), (80, 24), 0, 2).unwrap()
            .roaming(Some("host.example".into()), old, Config { silence: 100, retry: (10, 40), probes: 2 }, 0);
        let mut out = Vec::new();
        client.send(0, &mut out).unwrap();
        for datagram in out { server.receive(0, (), false, &datagram, &mut Vec::new()).unwrap(); }
        let mut out = Vec::new();
        server.send(0, &mut out).unwrap();
        for datagram in out { client.receive(0, old, false, &datagram).unwrap(); }
        for (_, _, bytes) in output.iter().filter(|r| r.0 == "out") {
            drop(server.screen(100).term_mut().feed(bytes));
        }
        client.keys(100, b"tick-0");
        for (now, addresses) in [(100, vec![old]), (110, vec![new])] {
            let id = client.route.resolve(now).unwrap().0;
            client.route.resolved(now, id, addresses);
        }
        let mut keys = Vec::new();
        let mut moves = Vec::new();
        // The first input reaches the new server, whose response waits in the network until after the next lookups.
        let mut out = Vec::new();
        client.send(111, &mut out).unwrap();
        assert!(!out.is_empty());
        for datagram in out {
            for address in client.route.destinations() {
                if *address != new { continue; }
                let mut items = Vec::new();
                server.receive(111, (), false, &datagram, &mut items).unwrap();
                keys.extend(items.into_iter().filter_map(|i| if let Item::Bytes(b) = i { Some(b) } else { None }).flatten());
            }
        }
        let mut delayed = Vec::new();
        server.send(111, &mut delayed).unwrap();
        assert!(!delayed.is_empty());
        for (now, addresses) in [(130, answers.clone()), (170, vec![old])] {
            let id = client.route.resolve(now).unwrap().0;
            client.route.resolved(now, id, addresses);
        }
        for datagram in delayed {
            let before = (*client.route.peer(), client.counts().next);
            client.receive(171, new, false, &datagram).unwrap();
            if *client.route.peer() != before.0 {
                moves.push((new, client.counts().next > before.1, *client.route.peer()));
            }
        }
        // Further interactive use must reach the new server, even though DNS last named the removed old address.
        client.keys(180, b"tick-1");
        let mut out = Vec::new();
        client.send(200, &mut out).unwrap();
        assert!(!out.is_empty());
        for datagram in out {
            for address in client.route.destinations() {
                if *address != new { continue; }
                let mut items = Vec::new();
                server.receive(200, (), false, &datagram, &mut items).unwrap();
                keys.extend(items.into_iter().filter_map(|i| if let Item::Bytes(b) = i { Some(b) } else { None }).flatten());
            }
        }
        let wanted = grid(&degrade(&server.screen(200).term().snapshot(), &Target::MOSH, &term::Colors::default().palette));
        assert_eq!(client.screen().grid(), wanted);
        assert_eq!((keys, *client.route.peer(), client.route.destinations().copied().collect::<Vec<_>>(), moves),
            (b"tick-0tick-1".to_vec(), new, vec![new], vec![(new, true, new)]), "later answer: {answers:?}");
    }
}
