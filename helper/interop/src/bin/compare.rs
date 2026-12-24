//! `compare DIR`: the differential's verdict over sessions in the corpus format (compare.py writes them from the bed's
//! records, one per cell, named PROFILE-TRANSPORT-TARGET-RUN.txt). Each cell over another transport agrees with stock
//! mosh's cell (transport `mosh`) when every screen stock's client ended a step with, its client showed during that
//! step or the next: screens compared cell by cell (text, style) and cursor, as Dispatch's terminal reads them. Exit status 1 when
//! any differ; the report says how.

use dispatch_protocol_interop::capture::{Capture, Event};
use dispatch_protocol_interop::screen::{Grid, recorded};
use std::collections::BTreeMap;
use std::process::ExitCode;

/// Per step (in order) and participant: every screen shown during it.
fn steps(capture: &Capture) -> Vec<(String, Vec<Grid>)> {
    let mut found: Vec<(String, Vec<Grid>)> = Vec::new();
    for (_, event) in &capture.events {
        match event {
            Event::Step(name) => found.push((name.clone(), Vec::new())),
            Event::Screen(shot) => found.last_mut().into_iter().for_each(|step| step.1.push(recorded(shot).0)),
            _ => {}
        }
    }
    found
}

/// The cell's name without its transport: (profile, target, run) as one key, and the transport.
fn cell(capture: &Capture) -> (String, String) {
    let field = |name: &str| {
        let cell = &capture.header.iter().find(|h| h.0 == "cell").expect("a cell header").1;
        cell.split(&format!("\"{name}\": ")).nth(1).unwrap().split([',', '}']).next().unwrap().trim_matches('"').to_string()
    };
    (format!("{} {} {}", field("profile"), field("target"), field("run")), field("transport"))
}

fn main() -> ExitCode {
    let dir = std::env::args().nth(1).expect("usage: compare DIR");
    let mut cells: BTreeMap<String, BTreeMap<String, Capture>> = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let capture = Capture::read(&entry.unwrap().path());
        let (key, transport) = cell(&capture);
        cells.entry(key).or_default().insert(transport, capture);
    }
    let mut differ = 0;
    for (key, transports) in &cells {
        let Some(stock) = transports.get("mosh").map(steps) else { continue };
        for (transport, capture) in transports.iter().filter(|t| t.0 != "mosh") {
            let theirs = steps(capture);
            let mut found = Vec::new();
            for (step, shown) in &stock {
                let Some(end) = shown.last() else { continue };
                // This step or the next: a step ends on the bed's first sight of its text, and the recorder may log
                // that frame a moment after the next step began.
                let at = theirs.iter().position(|t| &t.0 == step);
                let during: Vec<Grid> = at.into_iter().flat_map(|i| theirs[i..theirs.len().min(i + 2)].iter().flat_map(|t| t.1.clone())).collect();
                if !during.contains(end) {
                    let last = at.and_then(|i| theirs[i].1.last()).map(Grid::lines).unwrap_or_default();
                    let mine = end.lines();
                    let only = |a: &[String], b: &[String]| a.iter().filter(|l| !b.contains(l)).take(3).cloned().collect::<Vec<_>>();
                    found.push(format!("  {step}: stock only {:?}\n    {transport} only {:?}", only(&mine, &last), only(&last, &mine)));
                }
            }
            differ += usize::from(!found.is_empty());
            println!("{key} {transport}: {}", if found.is_empty() { "agrees with stock".into() } else { format!("{} steps differ", found.len()) });
            found.iter().for_each(|f| println!("{f}"));
        }
    }
    if differ > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
