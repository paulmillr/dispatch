//! A client's recorded session (helper/interop's format: `bed.py` writes them from the bed's records) against this
//! crate on the same session: the same keys, the same server states and echo acknowledgments at the same times.
//!
//! Usage: compare FILE...
//! Per file: the characters typed one at a time; for the recorded client (what its user saw: stock mosh's own
//! prediction, or this crate's in our client) and for this crate replayed, the time from a key until the screen held
//! the text typed so far one more time (the bed's typing rows: median, p95, max ms) and the screens holding text no
//! state the client received had (recorded screens as interop's `explain` classifies them), in the bed's typing steps
//! and in the rest; then this crate's counts. A screen that is typed ahead (local echo: the newest state but for the
//! cursor's row, which left of the cursor shows what a later state shows there) is counted on its own: a server that
//! gets several keys at once (a slow link, a server stopped and resumed) never has the lines between, so no state
//! equals such a screen though it shows no wrong character. This crate's other screens no state had are unconfirmed:
//! wrong, or typed ahead on a line that left before a state showed it (scrolled away, submitted, rewrapped).

use interop::capture::{Capture, Event};
use interop::explain::{Kind, bar, explain};
use interop::screen::{Grid, Screen, grid, recorded};
use predict::{Config, Predict};
use ssp::mosh::{Client, Item, Server};
use ssp::transport::Role;
use std::collections::HashSet;
use term::{Profile, Snapshot, Term};

/// A row by column: each cell's text, and an empty one for a wide cell's second column (as a stock client lays it out).
fn columns(row: &[(String, term::Style)]) -> Vec<&str> {
    let wide = |text: &str| {
        let mut term = Term::new(term::Config { cols: 8, rows: 1, scrollback: 0, profile: Profile::MOSH, ..term::Config::default() });
        term.feed(text.as_bytes());
        term.frame().display.x > 1
    };
    row.iter().flat_map(|(text, _)| std::iter::once(text.as_str()).chain((text.len() > 1 && wide(text)).then_some(""))).collect()
}

/// Typed ahead of the server: every row but the cursor's is the newest state's, the cursor's row left of the cursor is
/// what one of the `later` states shows there (text only: guesses may be underlined), and the screen is not the newest
/// state with only the cursor elsewhere, unless further right on its row (a typed space: a cursor left behind is not
/// typed text).
fn ahead(shot: &Grid, newest: &Grid, later: &[(u64, Grid)]) -> bool {
    let (x, y) = (usize::from(shot.cursor.0), usize::from(shot.cursor.1));
    let line = |grid: &Grid, at: usize| grid.rows.get(at).map(|row| row.iter().map(|c| c.0.as_str()).collect::<String>().trim_end().to_string());
    let rest = (usize::from(bar(shot))..shot.rows.len()).all(|at| at == y || line(shot, at) == line(newest, at));
    let typed = line(shot, y) != line(newest, y) || shot.cursor.1 == newest.cursor.1 && shot.cursor.0 > newest.cursor.0;
    let left = |grid: &Grid| grid.rows.get(y).map(|row| columns(row).into_iter().chain(std::iter::repeat(" ")).take(x).map(str::to_string).collect::<Vec<_>>());
    rest && typed && later.iter().any(|(_, state)| left(state) == left(shot))
}

fn text(grid: &Grid) -> String {
    grid.rows.iter().map(|row| row.iter().map(|cell| cell.0.as_str()).collect::<String>().trim_end().to_string()).collect::<Vec<_>>().join("\n")
}

/// Per character typed in a run of single printable keys: ms until a screen held the run so far once more.
#[derive(Default)]
struct Typing {
    run: String,
    waiting: Vec<(usize, u64, String, usize)>,
    latencies: Vec<Option<u64>>,
}

impl Typing {
    fn key(&mut self, at: u64, keys: &[u8], screen: &str) {
        match std::str::from_utf8(keys).ok().filter(|t| t.chars().count() == 1 && !t.chars().any(char::is_control)) {
            Some(typed) => {
                self.run.push_str(typed);
                self.latencies.push(None);
                self.waiting.push((self.latencies.len() - 1, at, self.run.clone(), screen.matches(self.run.as_str()).count()));
            }
            None => self.run.clear(),
        }
    }

    fn screen(&mut self, at: u64, screen: &str) {
        let latencies = &mut self.latencies;
        self.waiting.retain(|(index, typed, run, count)| {
            let seen = screen.matches(run.as_str()).count() > *count;
            if seen {
                latencies[*index] = Some((at - typed) / 1000);
            }
            !seen
        });
    }

    fn summary(&self) -> String {
        let mut values: Vec<u64> = self.latencies.iter().flatten().copied().collect();
        values.sort();
        let at = |q: f64| values.get(((values.len() as f64 * q).ceil() as usize).saturating_sub(1)).map_or("-".into(), u64::to_string);
        format!("{} / {} / {}{}", at(0.5), at(0.95), at(1.0), if values.len() < self.latencies.len() { format!(" ({} never)", self.latencies.len() - values.len()) } else { String::new() })
    }
}

fn main() {
    for path in std::env::args().skip(1) {
        let capture = Capture::read(std::path::Path::new(&path));
        let payloads = capture.payloads();
        let received = |side: Role| -> Vec<(u64, String, bool, Vec<u8>)> {
            capture.events.iter().filter_map(|(at, e)| match e {
                Event::Recv { id, side: s, from, tos, .. } if *s == side => Some((*at, from.clone(), tos & 3 == 3, payloads[*id].to_vec())),
                _ => None,
            }).collect()
        };
        // Which client state carried each typed byte (the server decodes them in order).
        let mut server: Server<Screen, String> = Server::new(&capture.key, Screen::server(80, 24), 0, 1).unwrap();
        let mut carried = Vec::new();
        for (at, from, congested, data) in received(Role::Server) {
            let mut items = Vec::new();
            let _ = server.receive(at / 1000, from, congested, &data, &mut items);
            for item in items {
                if let Item::Bytes(bytes) = item {
                    carried.extend(std::iter::repeat_n(server.number(), bytes.len()));
                }
            }
        }
        // The states the client received: when, the echo acknowledgment, the screen.
        let (cols, rows) = capture.events.iter().find_map(|(_, e)| if let Event::Size(c, r) = e { Some((*c, *r)) } else { None }).unwrap();
        let mut client = Client::new(&capture.key, Screen::client(cols, rows), (cols, rows), 0, 1).unwrap();
        let mut states: Vec<(u64, u64, Snapshot)> = Vec::new();
        for (at, _, congested, data) in received(Role::Client) {
            if let Ok(true) = client.receive(at / 1000, congested, &data) {
                states.push((at, client.echo(), client.screen().term().snapshot()));
            }
        }
        let grids: Vec<(u64, Grid)> = states.iter().map(|(at, _, snapshot)| (*at, grid(snapshot))).collect();
        let known: HashSet<String> = grids.iter().map(|(_, grid)| text(grid)).collect();
        // The recorded client: its screens as its user saw them.
        // Unexplained screens while typing (the bed's typing steps) and in the rest of the session.
        let (mut shown, mut unexplained, mut screen, mut typing) = (Typing::default(), [0, 0, 0], String::new(), false);
        for (at, event) in &capture.events {
            match event {
                Event::Step(name) => typing = name.starts_with("type"),
                Event::Keys(keys) => shown.key(*at, keys, &screen),
                Event::Screen(shot) => {
                    let (grid, lengths) = recorded(shot);
                    let kind = explain(&grid, &lengths, *at, &grids);
                    let next = grids.partition_point(|s| s.0 <= *at);
                    if kind == Kind::Unexplained {
                        unexplained[if ahead(&grid, &grids[next - 1].1, &grids[next..]) { 2 } else { usize::from(!typing) }] += 1;
                    }
                    screen = text(&grid);
                    shown.screen(*at, &screen);
                }
                _ => {}
            }
        }
        // This crate on the same keys and states.
        // As helper/interop's client makes it.
        let mut predict = Predict::new(Config { profile: Profile::MOSH_SERVER, ..Config::default() });
        let (mut ours, mut unconfirmed, mut screen, mut offset) = (Typing::default(), [0, 0], String::new(), 0);
        let mut next = 0;
        let keys = capture.events.iter().filter_map(|(at, e)| if let Event::Keys(k) = e { Some((*at, k)) } else { None });
        let mut keys = keys.peekable();
        let mut newest: Option<&(u64, u64, Snapshot)> = None;
        loop {
            let wake = predict.deadline().map(|ms| ms * 1000);
            let candidates = [keys.peek().map(|k| k.0), states.get(next).map(|s| s.0), wake];
            let Some(at) = candidates.into_iter().flatten().min() else { break };
            if keys.peek().is_some_and(|k| k.0 == at) {
                let (_, bytes) = keys.next().unwrap();
                predict.input(at / 1000, bytes);
                offset += bytes.len();
                predict.sent(carried.get(offset - 1).copied().unwrap_or(u64::MAX - 1));
                ours.key(at, bytes, &screen);
            } else if states.get(next).is_some_and(|s| s.0 == at) {
                newest = Some(&states[next]);
                next += 1;
                predict.update(at / 1000, &newest.unwrap().2, newest.unwrap().1);
            } else if let Some(state) = newest {
                predict.update(at / 1000, &state.2, state.1);
            } else {
                break;
            }
            let Some(state) = newest else { continue };
            let mut drawn = state.2.clone();
            predict.draw(&mut drawn);
            let shot = grid(&drawn);
            let now = text(&shot);
            if now != screen {
                if !known.contains(&now) {
                    unconfirmed[usize::from(ahead(&shot, &grids[next - 1].1, &grids[next..]))] += 1;
                }
                screen = now;
                ours.screen(at, &screen);
            }
        }
        let s = predict.stats();
        println!("{}: {} chars | shown {} ms, unexplained screens {} typing, {} else, {} typed ahead | ours {} ms, {} unconfirmed screens, {} typed ahead, drawn {} early {} undone {} hidden {} gone {}",
            capture.name, ours.latencies.len(), shown.summary(), unexplained[0], unexplained[1], unexplained[2], ours.summary(), unconfirmed[0], unconfirmed[1], s.drawn, s.early, s.undone, s.hidden, s.gone);
    }
}
