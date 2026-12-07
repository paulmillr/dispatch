//! The recorded stock sessions replayed into this side of the protocol (ssp) and Dispatch's terminal (term).

use crate::capture::{Capture, Event};
use crate::explain::{Kind, explain};
use crate::screen::{Grid, Screen, recorded};
use ssp::mosh::{Client, Drop, Item, Server};
use ssp::transport::Role;

/// What `side` received, in order: (microseconds, ECN congestion mark, datagram, source as `side` saw it).
fn received(capture: &Capture, side: Role) -> Vec<(u64, bool, Vec<u8>, String)> {
    let payloads = capture.payloads();
    capture.events.iter().filter_map(|(at, e)| match e {
        Event::Recv { id, side: s, from, tos, .. } if *s == side => Some((*at, tos & 3 == 3, payloads[*id].to_vec(), from.clone())),
        _ => None,
    }).collect()
}

/// The client's terminal size when it opened.
fn opened(capture: &Capture) -> (u16, u16) {
    capture.events.iter().find_map(|(_, e)| if let Event::Size(c, r) = e { Some((*c, *r)) } else { None }).unwrap()
}

/// A client fed `datagrams`: each state it accepted (time, state number, screen) and each datagram it refused.
fn client(capture: &Capture, datagrams: &[(u64, bool, Vec<u8>, String)]) -> (Vec<(u64, u64, Grid)>, Vec<(u64, Drop)>) {
    let (cols, rows) = opened(capture);
    let mut client = Client::new(&capture.key, Screen::client(cols, rows), (cols, rows), 0, 1).unwrap();
    let (mut states, mut refused) = (Vec::new(), Vec::new());
    for (at, congested, data, _) in datagrams {
        match client.receive(at / 1000, *congested, data) {
            Ok(true) => states.push((*at, client.number(), client.screen().grid())),
            Ok(false) => {}
            Err(drop) => refused.push((*at, drop)),
        }
    }
    (states, refused)
}

/// Every screen the recording holds: (time, grid, recorded length of each row).
fn shots(capture: &Capture) -> Vec<(u64, Grid, Vec<usize>)> {
    capture.events.iter().filter_map(|(at, e)| if let Event::Screen(shot) = e { Some((*at, shot)) } else { None })
        .map(|(at, shot)| { let (grid, lengths) = recorded(shot); (at, grid, lengths) }).collect()
}

fn kinds(capture: &Capture) -> (Vec<(u64, Kind)>, Vec<(u64, Drop)>) {
    let (states, refused) = client(capture, &received(capture, Role::Client));
    let states: Vec<(u64, Grid)> = states.into_iter().map(|(at, _, grid)| (at, grid)).collect();
    (shots(capture).into_iter().map(|(at, grid, lengths)| (at, explain(&grid, &lengths, at, &states))).collect(), refused)
}

#[test]
fn every_screen_the_stock_client_showed_is_a_state_it_received() {
    let mut found = Vec::new();
    let mut expected = Vec::new();
    for capture in Capture::corpus() {
        let (kinds, refused) = kinds(&capture);
        let unexplained: Vec<u64> = kinds.iter().filter(|k| k.1 == Kind::Unexplained).map(|k| k.0).collect();
        // The session ends at rest: the last screen is the newest state, drawn whole.
        found.push((capture.name.clone(), unexplained, refused, kinds.last().map(|k| k.1)));
        expected.push((capture.name, vec![], vec![], Some(Kind::Latest)));
    }
    assert_eq!(found, expected);
}

#[test]
fn a_screen_one_cell_off_is_unexplained() {
    let capture = Capture::corpus().into_iter().find(|c| c.name == "clean-shell").unwrap();
    let (states, _) = client(&capture, &received(&capture, Role::Client));
    let states: Vec<(u64, Grid)> = states.into_iter().map(|(at, _, grid)| (at, grid)).collect();
    let (at, grid, lengths) = shots(&capture).into_iter().rev().find(|s| explain(&s.1, &s.2, s.0, &states) == Kind::Latest).unwrap();
    let y = lengths.iter().position(|&l| l > 0).unwrap();
    let mut bold = grid.clone();
    bold.rows[y][0].1.flags ^= term::flag::BOLD;
    let mut text = grid.clone();
    text.rows[y][0].0 = "#".into();
    let mut cursor = grid.clone();
    cursor.cursor.0 += 1;
    let found: Vec<Kind> = [bold, text, cursor].iter().map(|g| explain(g, &lengths, at, &states)).collect();
    assert_eq!(found, vec![Kind::Unexplained; 3]);
}

/// Bytes runs merged: where one item ends and the next begins is not the stream's.
fn merged(items: impl IntoIterator<Item = Item>) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for item in items {
        match (out.last_mut(), item) {
            (Some(Item::Bytes(run)), Item::Bytes(more)) => run.extend(more),
            (_, item) => out.push(item),
        }
    }
    out
}

/// What the client should have sent: its size when it opened, then what was typed and every resize, in order. Keys
/// typed before its first datagram went through the terminal's line discipline first (ICRNL: CR became LF).
fn typed(capture: &Capture) -> Vec<Item> {
    let first = capture.events.iter().find(|(_, e)| matches!(e, Event::Send { side: Role::Client, .. })).unwrap().0;
    merged(capture.events.iter().filter_map(|(at, e)| match e {
        Event::Size(c, r) => Some(Item::Resize(*c, *r)),
        Event::Keys(keys) if *at < first => Some(Item::Bytes(keys.iter().map(|&b| if b == b'\r' { b'\n' } else { b }).collect())),
        Event::Keys(keys) => Some(Item::Bytes(keys.clone())),
        _ => None,
    }))
}

#[test]
fn the_server_got_what_was_typed_and_every_resize() {
    let (mut found, mut expected) = (Vec::new(), Vec::new());
    for capture in Capture::corpus() {
        let mut server: Server<Screen, String> = Server::new(&capture.key, Screen::server(80, 24), 0, 1).unwrap();
        let (mut items, mut refused) = (Vec::new(), Vec::new());
        for (at, congested, data, from) in received(&capture, Role::Server) {
            if let Err(drop) = server.receive(at / 1000, from, congested, &data, &mut items) {
                refused.push((at, drop));
            }
        }
        found.push((capture.name.clone(), merged(items), refused));
        expected.push((capture.name.clone(), typed(&capture), vec![]));
    }
    assert_eq!(found, expected);
}

/// SplitMix64: deterministic randomness for damage.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

/// The datagrams damaged as a hostile network would: each one lost, doubled, swapped with the next, cut short or with a
/// bit flipped (one in eight each), or left alone.
fn damaged(datagrams: &[(u64, bool, Vec<u8>, String)], rng: &mut Rng) -> Vec<(u64, bool, Vec<u8>, String)> {
    let mut out: Vec<(u64, bool, Vec<u8>, String)> = Vec::new();
    for d in datagrams {
        match rng.below(8) {
            0 => {}
            1 => out.extend([d.clone(), d.clone()]),
            2 if !out.is_empty() => {
                let last = out.pop().unwrap();
                out.extend([d.clone(), last]);
            }
            3 => out.push((d.0, d.1, d.2[..rng.below(d.2.len() as u64) as usize].to_vec(), d.3.clone())),
            4 => {
                let mut data = d.2.clone();
                let bit = rng.below(data.len() as u64 * 8);
                data[(bit / 8) as usize] ^= 1 << (bit % 8);
                out.push((d.0, d.1, data, d.3.clone()));
            }
            _ => out.push(d.clone()),
        }
    }
    out
}

#[test]
fn a_damaged_stream_never_shows_a_screen_the_server_did_not_have() {
    let (mut found, mut expected, mut accepted, mut refused) = (Vec::new(), Vec::new(), 0, 0);
    for capture in Capture::corpus() {
        let datagrams = received(&capture, Role::Client);
        let (genuine, _) = client(&capture, &datagrams);
        let mut rng = Rng(capture.name.len() as u64);
        for _ in 0..8 {
            let (states, drops) = client(&capture, &damaged(&datagrams, &mut rng));
            accepted += states.len();
            refused += drops.len();
            // Every screen shown is the genuine one of its number, numbers never going back.
            let wrong: Vec<u64> = states.iter().enumerate().filter(|(i, (_, number, grid))| {
                *i > 0 && states[i - 1].1 > *number || genuine.iter().find(|g| g.1 == *number).is_none_or(|g| &g.2 != grid)
            }).map(|(_, s)| s.1).collect();
            found.push((capture.name.clone(), wrong));
            expected.push((capture.name.clone(), vec![]));
        }
    }
    assert_eq!(found, expected);
    assert!(accepted > 0 && refused > 0, "the damage must leave something to accept and something to refuse");
}

/// A case file's string field (fixtures/cases/*.json: flat data written by hand, so a plain search does).
fn field(case: &str, name: &str) -> String {
    let path = format!("{}/fixtures/cases/{case}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    let start = text.find(&format!("\"{name}\": \"")).unwrap_or_else(|| panic!("{path}: no {name}")) + name.len() + 5;
    text[start..start + text[start..].find('"').unwrap()].to_string()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn our_server_sends_every_code_point_the_program_printed() {
    // E2: a joined emoji, a flag, VS16, VS15, a skin-tone modifier, a combining mark; a stock server sends the row's
    // code points in order. Ours, drawing for a new client and for one that holds a blank screen, sends them too.
    use ssp::mosh::Screen as _;
    let stock = String::from_utf8(unhex(&field("E2", "stock_server_host_bytes_for_the_row_hex"))).unwrap();
    let mut screen = Screen::server(40, 6);
    let blank = screen.clone();
    screen.term_mut().feed(&unhex(&field("E2", "application_output_hex")));
    let printed = |base: Option<&Screen>| {
        let mut out = Vec::new();
        screen.draw(base, &mut out);
        // What reaches cells: the bytes without their control sequences (CSI ... final byte, single controls).
        let mut text = String::new();
        let out = String::from_utf8(out).unwrap();
        let mut chars = out.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                if chars.next_if_eq(&'[').is_some() {
                    for d in chars.by_ref() {
                        if ('@'..='~').contains(&d) {
                            break;
                        }
                    }
                }
            } else if !c.is_control() {
                text.push(c);
            }
        }
        text.trim().to_string()
    };
    assert_eq!([printed(None), printed(Some(&blank))], [stock.clone(), stock]);
}
