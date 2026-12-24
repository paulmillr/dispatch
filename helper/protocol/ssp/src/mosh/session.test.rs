use super::*;
use crate::fixture::{Line, Rng, captures, example_table};
use crate::mosh::message;
use crate::mosh::{DETACH, MESSAGE};
use crate::sync::SHUTDOWN;

#[cfg(feature = "observe")]
#[path = "observe.test.rs"]
mod observe;

/// A stand-in screen: a size and a text. Its host output is `=TEXT` (a full redraw adds one `*` per cell first, so it
/// weighs like a real one); fed anything else (a stock server's output), it appends it.
#[derive(Debug, Clone, PartialEq)]
struct Page {
    size: (u16, u16),
    text: Vec<u8>,
}

impl Page {
    fn new(cols: u16, rows: u16) -> Self {
        Self { size: (cols, rows), text: Vec::new() }
    }
}

impl Screen for Page {
    fn size(&self) -> (u16, u16) {
        self.size
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.size = (cols, rows);
    }

    fn feed(&mut self, host: &[u8]) {
        let stars = host.iter().take_while(|&&b| b == b'*').count();
        match host[stars..].split_first() {
            Some((b'=', text)) => self.text = text.to_vec(),
            _ => self.text.extend(host),
        }
    }

    fn draw(&self, base: Option<&Self>, out: &mut Vec<u8>) {
        if base.is_some_and(|b| b.text == self.text && b.size == self.size) {
            return;
        }
        if base.is_none_or(|b| b.size != self.size) {
            out.resize(out.len() + usize::from(self.size.0) * usize::from(self.size.1), b'*');
        }
        out.push(b'=');
        out.extend(&self.text);
    }
}

/// What a whole message from `from` carried: base, target, ack, floor and its diff's items (host bytes as `host`).
fn summary(from: Role, compressed: &[u8]) -> (Role, u64, u64, u64, u64, String) {
    let mut data = Vec::new();
    crate::zlib::inflate(compressed, MESSAGE, &mut data).unwrap();
    let m = message::decode(&data).unwrap().0;
    let items: Vec<String> = super::super::item::decode(&m.diff).unwrap().into_iter().map(|i| match (from, i) {
        (Role::Client, Item::Bytes(b)) => format!("keys {}", String::from_utf8_lossy(&b).escape_debug()),
        (_, Item::Bytes(_)) => "host".into(),
        (_, Item::Resize(c, r)) => format!("resize {c}x{r}"),
        (_, Item::Echo(n)) => format!("echo {n}"),
    }).collect();
    (from, m.base, m.target, m.ack, m.floor, items.join("; "))
}

/// Reassembles the datagrams one side sent (in send order) into whole messages.
struct Pieces(crate::ocb::Ocb<crate::aes::Aes128>, crate::fragment::Assembler);

impl Pieces {
    fn new(key: &Key) -> Self {
        Self(crate::ocb::Ocb::new(crate::aes::Aes128::new(&key.0).unwrap(), 16), crate::fragment::Assembler::new(1, usize::MAX))
    }

    fn add(&mut self, datagram: &[u8]) -> Option<(Role, u64, u64, u64, u64, String)> {
        let mut plain = Vec::new();
        let d = crate::datagram::decode(&self.0, 2, datagram, &mut plain).unwrap();
        let whole = self.1.add(crate::fragment::Fragment::decode(d.payload).unwrap()).unwrap()?;
        Some(summary(d.from, &whole))
    }
}

/// The spec's worked example (section 16) replayed with both roles of this crate on a network without delay: the
/// client is a 20x5 terminal; the server runs `cat` on an 80x24 screen; the script types at the times the table shows.
/// Every datagram's direction, numbers and kinds of items match the table (host bytes are this test's stand-in screen,
/// so only their presence is compared), each within 6 ms of the stock time.
#[test]
fn spec_example() {
    let key = Key::parse("nm06PZNqgMup9qjsotif/A").unwrap();
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
    let mut client: Option<Client<Page>> = None;
    let (mut trace, mut pieces) = (Vec::new(), Pieces::new(&key));
    for now in 0..4100u64 {
        match now {
            15 => client = Some(Client::new(&key, Page::new(80, 24), (20, 5), now, 2).unwrap()),
            20 => server.screen(now).text = b"\n".to_vec(),
            1509 => client.as_mut().unwrap().keys(now, b"hi"),
            2209 => client.as_mut().unwrap().keys(now, b"\r"),
            2909 => client.as_mut().unwrap().resize(now, 24, 6),
            3809 => client.as_mut().unwrap().keys(now, b"\x04"),
            _ => {}
        }
        let Some(c) = client.as_mut() else { continue };
        // Within one millisecond the server goes first (as the stock pair did when both timers fired together).
        for _ in 0..4 {
            let mut back = Vec::new();
            server.send(now, &mut back).unwrap();
            for d in &back {
                trace.extend(pieces.add(d).map(|m| (now, m)));
                c.receive(now, false, d).unwrap();
            }
            let mut out = Vec::new();
            c.send(now, &mut out).unwrap();
            for d in &out {
                trace.extend(pieces.add(d).map(|m| (now, m)));
                let mut input = Vec::new();
                server.receive(now, (), false, d, &mut input).unwrap();
                for i in input {
                    match i {
                        Item::Resize(cols, rows) => server.screen(now).size = (cols, rows),
                        Item::Bytes(k) if k == b"\x04" => server.shutdown(now),
                        Item::Bytes(k) if k == b"\r" => server.screen(now).text.extend(b"\r\nhi\r\n"),
                        Item::Bytes(k) => server.screen(now).text.extend(k),
                        Item::Echo(_) => unreachable!(),
                    }
                }
            }
        }
    }
    let rows = example_table();
    // The table's diff column in `summary`'s words.
    let item = |part: &str| match part.split_once(' ') {
        _ if part == "(empty)" => None,
        _ if part.starts_with("host bytes") => Some("host".to_string()),
        Some(("echo", n)) => Some(format!("echo {}", n.trim_start_matches("ack "))),
        Some(("keys", k)) => Some(format!("keys {}", match k.trim_matches('`') { "CR" => "\\r", "U+0004" => "\\u{4}", k => k })),
        _ => Some(part.to_string()),
    };
    let expected: Vec<_> = rows.iter().map(|r| {
        let items: Vec<String> = r.diff.split("; ").filter_map(item).collect();
        (r.from, r.base, r.target, r.ack, r.floor, items.join("; "))
    }).collect();
    let got: Vec<_> = trace.iter().map(|t| t.1.clone()).collect();
    assert_eq!(got, expected);
    let late: Vec<(f64, u64)> = rows.iter().zip(&trace).map(|(r, t)| (r.ms, t.0)).filter(|(ms, t)| (*t as f64 - ms).abs() > 6.0).collect();
    assert_eq!(late, [], "datagrams more than 6 ms off the stock times");
    assert_eq!((client.unwrap().status(4100), server.status(4100)), (Status::Closed { clean: true }, Status::Closed { clean: true }));
}

/// Every capture replayed into this crate's client and server, each datagram in the order and at the time the stock
/// side received it: none is dropped; every acknowledgment a stock side sent names the peer state this crate holds as
/// newest at that moment (or held until less than 1 ms before: capture times are wire times, and a stock process may
/// send on a timer before reading a datagram already waiting); the server hands out exactly the stock client's input (its states rebuilt from all it sent):
/// every key byte once, in order, and the last size.
#[test]
fn replays() {
    for c in captures() {
        let key = Key::parse(&c.key).unwrap();
        let sizes: Vec<(u16, u16)> = c.lines.iter().filter_map(|l| if let Line::Size { cols, rows, .. } = l { Some((*cols, *rows)) } else { None }).collect();
        let mut client = Client::new(&key, Page::new(80, 24), sizes[0], 0, 3).unwrap();
        let mut server: Server<Page, String> = Server::new(&key, Page::new(80, 24), 0, 4).unwrap();
        let sent: std::collections::HashMap<usize, &[u8]> = c.lines.iter().filter_map(|l| match l {
            Line::Send { id, data, .. } => Some((*id, &data[..])),
            _ => None,
        }).collect();
        let (mut keys, mut resizes, mut acks) = (Vec::new(), Vec::new(), 0);
        // Per side: (when our newest changed, what it was before), to accept a stock ack sent just before reading.
        let mut changes: [Vec<(u64, u64)>; 2] = [vec![], vec![]];
        let mut pieces = [Pieces::new(&key), Pieces::new(&key)];
        let mut stock = std::collections::HashMap::from([(0u64, Input::default())]);
        for m in c.messages(Role::Client) {
            let m = message::decode(&m).unwrap().0;
            let mut state = stock[&m.base].clone();
            if !m.diff.is_empty() {
                crate::sync::State::apply(&mut state, &m.diff).unwrap();
            }
            stock.insert(m.target, state);
        }
        for l in &c.lines {
            match l {
                Line::Recv { at, id, side: Role::Client, tos, .. } => {
                    let before = client.number();
                    let got = client.receive(at / 1000, tos & 3 == 3, sent[id]);
                    changes[0].push((*at, before));
                    assert!(got.is_ok(), "{} client datagram {id}: {got:?}", c.name);
                }
                Line::Recv { at, id, side: Role::Server, from, tos, .. } => {
                    let mut input = Vec::new();
                    let before = server.number();
                    let got = server.receive(at / 1000, from.clone(), tos & 3 == 3, sent[id], &mut input);
                    changes[1].push((*at, before));
                    assert!(got.is_ok(), "{} server datagram {id}: {got:?}", c.name);
                    for i in input {
                        match i {
                            Item::Bytes(b) => keys.extend(b),
                            Item::Resize(cols, rows) => resizes.push((cols, rows)),
                            Item::Echo(_) => unreachable!(),
                        }
                    }
                }
                Line::Send { at, id, side, data, .. } => {
                    let s = (*side == Role::Server) as usize;
                    let ours = if s == 0 { client.number() } else { server.number() };
                    if let Some((_, _, _, ack, _, _)) = pieces[s].add(data) {
                        let recent = changes[s].iter().rev().take_while(|c| c.0 + 1000 > *at).any(|c| c.1 == ack);
                        assert!(ack == ours || recent, "{} datagram {id} from {side:?}: ack {ack}, ours {ours}", c.name);
                        acks += 1;
                    }
                }
                _ => {}
            }
        }
        let (mut sent_keys, mut sent_size) = (Vec::new(), None);
        for i in stock[&server.number()].since(0) {
            match i {
                Item::Bytes(b) => sent_keys.extend(b),
                Item::Resize(c, r) => sent_size = Some((c, r)),
                Item::Echo(_) => {}
            }
        }
        assert_eq!((String::from_utf8_lossy(&keys), resizes.last()), (String::from_utf8_lossy(&sent_keys), sent_size.as_ref()), "{}", c.name);
        assert!(acks > 0);
    }
}

/// Client and server over a network that loses, delays (reorders), duplicates, truncates and flips bits of datagrams,
/// with blackouts long enough for port hops (which must happen) and the server's detach (one send, then none), the client typing and resizing, the server's
/// screen changing. No panic; a damaged datagram is always dropped and an intact one never; the client only ever shows
/// a (screen, echo) the server had, never an older one than before; the server hands out the client's keys in order;
/// `deadline` is never later than a send that happens with nothing changed since; once the network is clean both
/// converge: the client shows the server's screen with its last input echoed, the server has every key and the last
/// size, and sends to the client's newest port.
#[test]
fn fuzz() {
    for seed in 0..24u64 {
        let mut rng = Rng(1000 + seed);
        let key = Key(rng.bytes(16).try_into().unwrap());
        let mut server: Server<Page, u32> = Server::new(&key, Page::new(80, 24), 0, seed).unwrap();
        let mut client = Client::new(&key, Page::new(80, 24), (100, 30), 0, seed + 1).unwrap();
        let (mut port, mut size, mut typed, mut keys, mut sizes) = (1u32, (100, 30), Vec::new(), Vec::new(), Vec::new());
        let (mut history, mut shown, mut carried, mut fresh_input) = (vec![(Page::new(80, 24), 0u64)], 0, 0, false);
        // (arrival, to the server, source port, bytes, damaged)
        let mut wire: Vec<(u64, bool, u32, Vec<u8>, bool)> = Vec::new();
        let (loss, end) = (rng.below(50), 30_000);
        let blackout = [(0, 0), (5_000, 17_000), (2_000, 47_000)][seed as usize % 3];
        let mut due = [client.deadline(0), server.deadline(0)];
        let mut detached = None;
        for now in 0..end + 30_000 {
            let bad = now < end;
            let mut changed = [false, false];
            let (arrived, later): (Vec<_>, Vec<_>) = wire.drain(..).partition(|w| w.0 <= now);
            wire = later;
            for (_, to_server, from, data, damaged) in arrived {
                let got = if to_server {
                    let mut input = Vec::new();
                    let r = server.receive(now, from, false, &data, &mut input);
                    for i in input {
                        match i {
                            Item::Bytes(b) => keys.extend(b),
                            Item::Resize(c, r) => {
                                sizes.push((c, r));
                                server.screen(now).size = (c, r);
                            }
                            Item::Echo(_) => unreachable!(),
                        }
                    }
                    r.map(|_| ())
                } else {
                    let r = client.receive(now, false, &data);
                    if r == Ok(true) {
                        let at = history[shown..].iter().position(|h| h.0 == *client.screen() && h.1 == client.echo());
                        assert!(at.is_some(), "seed {seed}: client shows a state the server never had");
                        shown += at.unwrap();
                    }
                    r.map(|_| ())
                };
                assert_eq!(got.is_err(), damaged, "seed {seed} at {now}: {got:?}");
                changed[to_server as usize] = true;
            }
            assert_eq!(keys, typed[..keys.len()], "seed {seed}: keys out of order");
            if bad && rng.below(150) == 0 {
                let n = 1 + rng.below(4) as usize;
                let k = rng.bytes(n);
                client.keys(now, &k);
                typed.extend(k);
                (changed[0], fresh_input) = (true, true);
            }
            if bad && rng.below(4000) == 0 {
                size = (1 + rng.below(300) as u16, 1 + rng.below(100) as u16);
                client.resize(now, size.0, size.1);
                (changed[0], fresh_input) = (true, true);
            }
            if bad && rng.below(400) == 0 {
                server.screen(now).text = rng.blob(60);
                changed[1] = true;
            }
            for side in 0..2 {
                let mut out = Vec::new();
                if side == 0 {
                    if client.send(now, &mut out).unwrap() {
                        port += 1;
                    }
                    if !out.is_empty() && std::mem::take(&mut fresh_input) {
                        carried = client.latest();
                    }
                } else {
                    server.send(now, &mut out).unwrap();
                    // Spec 3.7: the send that finds the client silent for 40 s is the last until it is heard again.
                    let silent = now - server.heard().unwrap_or(0);
                    if !out.is_empty() && silent > DETACH {
                        assert!(detached != server.heard(), "seed {seed}: sent again at {now} to a client silent for {silent} ms");
                        detached = server.heard();
                    }
                    let local = server.session.engine.local();
                    if !out.is_empty() && history.last().is_none_or(|h| h.0 != local.screen || h.1 != local.echo) {
                        history.push((local.screen.clone(), local.echo));
                    }
                }
                if !out.is_empty() && !changed[side] {
                    assert!(due[side].is_some_and(|d| d <= now), "seed {seed} side {side}: sent at {now}, deadline was {:?}", due[side]);
                }
                due[side] = if side == 0 { client.deadline(now) } else { server.deadline(now) };
                for mut d in out {
                    let dark = now >= blackout.0 && now < blackout.1;
                    if dark || (bad && rng.below(100) < loss) {
                        continue;
                    }
                    let damaged = bad && rng.below(20) == 0;
                    if damaged {
                        if rng.below(2) == 0 {
                            d.truncate(rng.below(d.len() as u64) as usize);
                        } else {
                            let bit = rng.below(8 * d.len() as u64) as usize;
                            d[bit / 8] ^= 1 << (bit % 8);
                        }
                    }
                    let copies = if bad && rng.below(10) == 0 { 2 } else { 1 };
                    for _ in 0..copies {
                        wire.push((now + if bad { rng.below(300) } else { 20 }, side == 0, port, d.clone(), damaged));
                    }
                }
            }
        }
        let current = (&server.session.engine.local().screen, client.echo());
        assert_eq!((client.screen(), carried), current, "seed {seed}: no convergence");
        assert_eq!((keys, sizes.last()), (typed, Some(&size)), "seed {seed}");
        assert_eq!(server.peer(), Some(&port), "seed {seed}");
        assert!(port > 1 || blackout.1 - blackout.0 < HOP, "seed {seed}: no port hop through a {} ms blackout", blackout.1 - blackout.0);
    }
}

/// The sequence number of a datagram.
fn seq(key: &Key, datagram: &[u8]) -> u64 {
    let ocb = crate::ocb::Ocb::new(crate::aes::Aes128::new(&key.0).unwrap(), 16);
    crate::datagram::decode(&ocb, 2, datagram, &mut Vec::new()).unwrap().seq
}

/// Detach (spec 3.7): a server whose client has been silent for more than 40 s right after a send stops: from then on
/// it sends nothing (no datagram, no sequence number, no state) while its screen changes. The client's next datagram
/// re-attaches it, and it answers at once with a diff from its newest acknowledged state, numbered right after the
/// last state it sent. A stop request while detached ends it at once, without the exchange (the application ending
/// while detached is in `stops`).
#[test]
fn detach() {
    let key = Key([5; 16]);
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
    let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap();
    let (mut sent, mut heard, mut pieces) = (Vec::new(), 0, Pieces::new(&key));
    for now in 0..62_000u64 {
        if now == 50_000 {
            server.screen(now).text = b"changed while detached".to_vec();
        }
        // The client is frozen from 1 s to 60 s: it sends nothing (what it receives waits for it).
        if !(1_000..60_000).contains(&now) {
            let mut out = Vec::new();
            client.send(now, &mut out).unwrap();
            for d in &out {
                server.receive(now, (), false, d, &mut Vec::new()).unwrap();
                heard = if now < 60_000 { now } else { heard };
            }
        }
        let mut out = Vec::new();
        server.send(now, &mut out).unwrap();
        for d in &out {
            let (_, base, target, ..) = pieces.add(d).unwrap();
            sent.push((now, seq(&key, d), base, target));
            client.receive(now, false, d).unwrap();
        }
    }
    let before: Vec<_> = sent.iter().filter(|s| s.0 < 60_000).collect();
    let last = *before.last().unwrap();
    let first_late = before.iter().find(|s| s.0.saturating_sub(heard) > DETACH).map(|s| s.0);
    let after = sent.iter().find(|s| s.0 >= 60_000).unwrap();
    assert_eq!(first_late, Some(last.0), "the send that finds the client silent for 40 s is the last one");
    assert_eq!(*after, (60_000, last.1 + 1, last.3, last.3 + 1), "answers at once, next sequence and state numbers");
    let mut lone: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 3).unwrap();
    let mut c = Client::new(&key, Page::new(80, 24), (80, 24), 0, 4).unwrap();
    let mut out = Vec::new();
    c.send(0, &mut out).unwrap();
    lone.receive(0, (), false, &out[0], &mut Vec::new()).unwrap();
    let mut quiet = 0;
    for now in 0..45_000 {
        let mut out = Vec::new();
        lone.send(now, &mut out).unwrap();
        quiet = if out.is_empty() { quiet } else { now };
    }
    lone.stop(45_000);
    let mut out = Vec::new();
    lone.send(45_000, &mut out).unwrap();
    assert_eq!((quiet > DETACH, out.len(), lone.status(45_000), lone.deadline(45_000)), (true, 0, Status::Closed { clean: false }, None));
}

/// Never more than 4 MiB before compression (spec 4.3): a 5 MiB paste goes out in messages within the limit (held
/// back until earlier input is acknowledged), and the server gets all of it, in order; a server screen too large for
/// one message is refused, not sent.
#[test]
fn large() {
    let key = Key([6; 16]);
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
    let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap();
    let paste: Vec<u8> = (0..5usize << 20).map(|i| b'a' + (i % 23) as u8).collect();
    let mut keys = Vec::new();
    for now in 0..5_000u64 {
        if now == 10 {
            client.keys(now, &paste);
        }
        let mut out = Vec::new();
        client.send(now, &mut out).unwrap();
        for d in &out {
            let mut input = Vec::new();
            server.receive(now, (), false, d, &mut input).unwrap();
            input.into_iter().for_each(|i| if let Item::Bytes(b) = i { keys.extend(b) });
        }
        let mut back = Vec::new();
        server.send(now, &mut back).unwrap();
        for d in &back {
            client.receive(now, false, d).unwrap();
        }
    }
    assert!(keys == paste, "server got {} of {} bytes", keys.len(), paste.len());
    server.screen(5_000).text = vec![b'x'; MESSAGE + 1];
    let mut out = Vec::new();
    assert_eq!((server.send(10_000, &mut out), out.len()), (Err(Refused::Large), 0));
}

/// A client and a server on a network without delay, for the stop and shutdown cases: `cut` says when the client's
/// datagrams are dropped, `act` acts on the server each millisecond. Returns the server's messages as (time, target).
fn ending(end: u64, cut: impl Fn(u64) -> bool, mut act: impl FnMut(u64, &mut Server<Page, ()>, &Client<Page>)) -> (Vec<(u64, u64)>, Server<Page, ()>, Client<Page>) {
    let key = Key([8; 16]);
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
    let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap();
    let (mut sent, mut pieces) = (Vec::new(), Pieces::new(&key));
    for now in 0..end {
        act(now, &mut server, &client);
        let mut out = Vec::new();
        client.send(now, &mut out).unwrap();
        for d in out.iter().filter(|_| !cut(now)) {
            server.receive(now, (), false, d, &mut Vec::new()).unwrap();
        }
        let mut back = Vec::new();
        server.send(now, &mut back).unwrap();
        for d in &back {
            sent.extend(pieces.add(d).map(|m| (now, m.2)));
            client.receive(now, false, d).unwrap();
        }
    }
    (sent, server, client)
}

/// Stop requests and the end of the application (differential cases S1, S2, S3; shutdown ack timing V1):
/// - a server that never heard a client ends at once on a stop request;
/// - a stop request starts the exchange; while the client stays silent, 16 shutdown messages go out a send interval
///   apart and the server gives up one interval after the last; a second stop request ends it at once;
/// - the application ending while the server is detached leaves the shutdown pending, sending nothing: a client heard
///   within 10 s gets the shutdown at once and both end cleanly; a client never heard again makes the server give up
///   after the 10 s; a stop request while detached ends it at once.
#[test]
fn stops() {
    let mut never: Server<Page, ()> = Server::new(&Key([8; 16]), Page::new(80, 24), 0, 1).unwrap();
    never.stop(2000);
    let mut out = Vec::new();
    never.send(2000, &mut out).unwrap();
    assert_eq!((never.status(2000), out.len(), never.deadline(2000)), (Status::Closed { clean: false }, 0, None));

    let (mut closed, mut stopped) = (None, None);
    let (sent, ..) = ending(3000, |t| t >= 1500, |now, s, _| {
        if now == 2000 {
            s.stop(now);
        }
        if closed.is_none() && s.status(now) != Status::Closing && now > 2000 {
            closed = Some(now);
        }
    });
    let shutdown: Vec<u64> = sent.iter().filter(|m| m.1 == SHUTDOWN).map(|m| m.0).collect();
    let gaps: Vec<u64> = shutdown.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!((shutdown.len(), shutdown[0], gaps.iter().all(|&g| g == gaps[0])), (16, 2000, true));
    assert_eq!(closed, Some(shutdown[15] + gaps[0]));
    let (sent, ..) = ending(3000, |t| t >= 1500, |now, s, _| {
        if now == 2000 || now == 2005 {
            s.stop(now);
        }
        if stopped.is_none() && s.status(now) == (Status::Closed { clean: false }) {
            stopped = Some(now);
        }
    });
    assert_eq!((sent.iter().filter(|m| m.1 == SHUTDOWN).count(), stopped), (1, Some(2005)));

    // Detached (client cut off from 1.5 s), the application ends at 47 s; the client gets through again from 50 s.
    let (sent, server, client) = ending(53_000, |t| (1_500..50_000).contains(&t), |now, s, _| {
        if now == 47_000 {
            s.shutdown(now);
        }
    });
    let after: Vec<&(u64, u64)> = sent.iter().filter(|m| m.0 > 43_000).collect();
    assert!(after[0].0 >= 50_000 && after[0].1 == SHUTDOWN, "{after:?}");
    assert_eq!((server.status(53_000), client.status(53_000)), (Status::Closed { clean: true }, Status::Closed { clean: true }));
    let mut states = Vec::new();
    let (sent, ..) = ending(58_000, |t| t >= 1_500, |now, s, _| {
        if now == 47_000 {
            s.shutdown(now);
        }
        if [55_000, 56_999, 57_000].contains(&now) {
            states.push((s.status(now), s.deadline(now)));
        }
    });
    assert!(sent.iter().all(|m| m.0 < 43_000));
    assert_eq!(states, [(Status::Closing, Some(57_000)), (Status::Closing, Some(57_000)), (Status::Closed { clean: false }, None)]);
    let (sent, server, _) = ending(53_000, |t| (1_500..50_000).contains(&t), |now, s, _| {
        if now == 47_000 {
            s.stop(now);
        }
    });
    assert!(sent.iter().all(|m| m.0 < 43_000) && server.status(53_000) == (Status::Closed { clean: false }));
}

/// The application ending before any client was heard (spec 6.13: as detached): the shutdown stays pending, sending
/// nothing; a client heard within 10 s gets the shutdown at once and both end cleanly; with no client the server
/// gives up after the 10 s.
#[test]
fn never_heard() {
    let (sent, server, client) = ending(9_000, |t| t < 5_000, |now, s, _| {
        if now == 2_000 {
            s.shutdown(now);
        }
    });
    assert!(sent[0].0 >= 5_000 && sent[0].1 == SHUTDOWN, "{sent:?}");
    assert_eq!((server.status(9_000), client.status(9_000)), (Status::Closed { clean: true }, Status::Closed { clean: true }));
    let mut states = Vec::new();
    let (sent, ..) = ending(13_000, |_| true, |now, s, _| {
        if now == 2_000 {
            s.shutdown(now);
        }
        if [2_000, 11_999, 12_000].contains(&now) {
            states.push((s.status(now), s.deadline(now)));
        }
    });
    let closing = (Status::Closing, Some(12_000));
    assert_eq!((sent, states), (vec![], vec![closing, closing, (Status::Closed { clean: false }, None)]));
}

/// A client ignores further stop requests while its own shutdown runs (spec 6.11): the exchange goes on and ends
/// cleanly when the server acknowledges.
#[test]
fn client_stops_once() {
    let mut client_status = Vec::new();
    let key = Key([8; 16]);
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
    let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap();
    for now in 0..3_000u64 {
        if now == 2_000 {
            client.shutdown(now);
        }
        if now == 2_001 || now == 2_002 {
            client.stop(now);
            client_status.push(client.status(now));
        }
        let mut out = Vec::new();
        client.send(now, &mut out).unwrap();
        // The server hears the client only from 2010 on, so the exchange is still running at the stop requests.
        for d in out.iter().filter(|_| !(2_000..2_010).contains(&now)) {
            server.receive(now, (), false, d, &mut Vec::new()).unwrap();
        }
        let mut back = Vec::new();
        server.send(now, &mut back).unwrap();
        for d in &back {
            client.receive(now, false, d).unwrap();
        }
    }
    assert_eq!(client_status, [Status::Closing, Status::Closing]);
    assert_eq!((client.status(3_000), server.status(3_000)), (Status::Closed { clean: true }, Status::Closed { clean: true }));
}

/// A client whose shutdown gets no answer (server datagrams lost) sends all 16 shutdown messages and ends unclean,
/// however many stop requests come during it (case S4).
#[test]
fn client_unanswered() {
    let key = Key([8; 16]);
    for extra in [vec![], vec![1_805], vec![1_900]] {
        let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
        let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap();
        let (mut shutdowns, mut pieces) = (0, Pieces::new(&key));
        for now in 0..3_000u64 {
            if now == 1_800 {
                client.stop(now);
            }
            if extra.contains(&now) {
                client.stop(now);
            }
            let mut out = Vec::new();
            client.send(now, &mut out).unwrap();
            for d in &out {
                shutdowns += pieces.add(d).is_some_and(|m| m.2 == SHUTDOWN) as usize;
                server.receive(now, (), false, d, &mut Vec::new()).unwrap();
            }
            let mut back = Vec::new();
            server.send(now, &mut back).unwrap();
            for d in back.iter().filter(|_| now < 1_500) {
                client.receive(now, false, d).unwrap();
            }
        }
        assert_eq!((shutdowns, client.status(3_000)), (16, Status::Closed { clean: false }), "stops at 1800 and {extra:?}");
    }
}

/// Outages, server address changes, unanswered addresses and alternating answers all use the same policy.
/// Once the server is reached, keys and screen converge without a new session; a literal stays at its address.
#[test]
fn server_roaming() {
    use crate::roam;
    for scenario in ["change", "outage", "no-answer", "alternating", "literal"] {
        let key = Key([13; 16]);
        let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 1).unwrap();
        let config = roam::Config { silence: 1000, retry: (100, 800), probes: 2 };
        let name = (scenario != "literal").then(|| "host.example".to_string());
        let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 2).unwrap().roaming(name, 1, config, 0);
        let (mut queries, mut keys) = (0, Vec::new());
        for now in 0..8000 {
            if now == 2500 { client.keys(now, b"typed during outage"); }
            if let Some((id, _)) = client.route.resolve(now) {
                queries += 1;
                let answers = match (scenario, queries) {
                    ("no-answer", 1) => vec![3],
                    ("alternating", n) if n % 2 == 1 => vec![1],
                    _ => vec![1, 2],
                };
                client.route.resolved(now, id, answers);
            }
            let mut out = Vec::new();
            client.send(now, &mut out).unwrap();
            let destinations: Vec<_> = client.route.destinations().copied().collect();
            for datagram in out {
                for &address in &destinations {
                    if (2000..3000).contains(&now) { continue; }
                    let actual = if now < 2000 || scenario == "outage" { 1 } else { 2 };
                    if address == actual {
                        let mut input = Vec::new();
                        server.receive(now, (), false, &datagram, &mut input).unwrap();
                        for item in input {
                            if let Item::Bytes(bytes) = item {
                                keys.extend(&bytes);
                                server.screen(now).text.extend(bytes);
                            }
                        }
                    }
                }
            }
            let mut back = Vec::new();
            server.send(now, &mut back).unwrap();
            for datagram in back {
                if now < 2000 {
                    client.receive(now, 1, false, &datagram).unwrap();
                } else if now >= 3000 {
                    let actual = if scenario == "outage" { 1 } else { 2 };
                    if destinations.contains(&actual) { client.receive(now, actual, false, &datagram).unwrap(); }
                }
            }
        }
        let recovered = scenario != "literal";
        let text = if recovered { b"typed during outage".to_vec() } else { vec![] };
        assert_eq!((keys, client.screen().clone(), *client.route.peer(), queries > 0),
            (text.clone(), Page { size: (80, 24), text }, if recovered && scenario != "outage" { 2 } else { 1 }, recovered), "{scenario}");
    }
}

#[test]
fn roaming_counts_authenticated_fragments_before_message_decode() {
    let key = Key([15; 16]);
    let config = crate::roam::Config { silence: 100, retry: (10, 40), probes: 2 };
    let mut client = Client::new(&key, Page::new(80, 24), (80, 24), 0, 1).unwrap()
        .roaming(Some("host.example".into()), 1, config, 0);
    let mut server: Server<Page, ()> = Server::new(&key, Page::new(80, 24), 0, 2).unwrap();
    let mut out = Vec::new();
    client.send(0, &mut out).unwrap();
    server.receive(0, (), false, &out[0], &mut Vec::new()).unwrap();
    server.screen(0).text = Rng(16).bytes(3000);
    let mut back = Vec::new();
    server.send(0, &mut back).unwrap();
    assert!(back.len() > 1);
    let id = client.route.resolve(100).unwrap().0;
    client.route.resolved(100, id, [2]);
    assert_eq!(client.receive(100, 2, false, &back[0]), Ok(false));
    assert_eq!((*client.route.peer(), client.route.deadline()), (2, Some(200)));
    assert_eq!(client.receive(101, 1, false, &back[0]), Ok(false));
    assert_eq!((*client.route.peer(), client.route.deadline()), (2, Some(200)));
    for datagram in &back[1..] { client.receive(102, 2, false, datagram).unwrap(); }
    assert_eq!(client.screen(), &*server.screen(102));
    client.shutdown(103);
    client.send(10_103, &mut Vec::new()).unwrap();
    assert_eq!((client.status(10_103), client.deadline(10_103)), (Status::Closed { clean: false }, None));
}

#[test]
fn an_oversized_resize_rejects_the_whole_diff_before_drawing() {
    let mut terminal = Terminal::new(Page::new(80, 24));
    let before = terminal.clone();
    let mut diff = Vec::new();
    super::super::item::encode(&[Item::Bytes(b"partial".to_vec()), Item::Resize(4096, 65)], &mut diff);
    assert!(terminal.apply(&diff).is_err());
    assert_eq!(terminal, before);
}
