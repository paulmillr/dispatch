//! Seeded random control streams (valid and malformed `%begin`/`%end` blocks, notifications, layouts, ids,
//! commands asked and not) into the adapter, in following and driving modes: it never panics, its nodes stay within
//! their share (`NODES` per stream, `RESERVE` left for the host's own), and its buffers within their caps. A failure
//! names the seed, the case and the line.
use super::*;
use crate::testing::backend;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) }
    fn below(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str { items[self.below(items.len() as u64) as usize] }
}

/// An id of `kind` (`%`, `@`, `$`): mostly small, at times huge, malformed or another kind's.
fn id(rng: &mut Rng, kind: char) -> String {
    match rng.below(10) {
        0 => format!("{kind}{}", u64::MAX),
        1 => format!("{kind}"),
        2 => format!("{}{}", rng.pick(&["%", "@", "$", "#", ""]), rng.below(9)),
        3 => format!("{kind}-{}", rng.below(9)),
        4 => format!("{kind}{}x", rng.below(9)),
        _ => { let bound = if rng.below(4) == 0 { 70_000 } else { 12 }; format!("{kind}{}", rng.below(bound)) }
    }
}

/// A layout string: well formed, nested, or broken (sizes past tmux's, wrong checksums, cut short).
fn layout(rng: &mut Rng, depth: u32) -> String {
    let size = |rng: &mut Rng| [0, 1, 80, 9999, 10_000, 10_001, 65_535, 4_294_967_295u64][rng.below(8) as usize];
    let cell = |rng: &mut Rng| format!("{}x{},{},{}", size(rng), size(rng), rng.below(100), rng.below(100));
    if depth > 3 || rng.below(3) == 0 { return format!("{},{}", cell(rng), rng.below(12)) }
    let (open, close) = if rng.below(2) == 0 { ('{', '}') } else { ('[', ']') };
    let children: Vec<String> = (0..rng.below(4)).map(|_| layout(rng, depth + 1)).collect();
    let mut text = format!("{}{open}{}{close}", cell(rng), children.join(","));
    if rng.below(8) == 0 { let cut = rng.below(text.len() as u64 + 1) as usize; text.truncate(cut); }
    text
}

fn line(rng: &mut Rng, block: &mut u64) -> Vec<u8> {
    let stamp = |rng: &mut Rng, block: u64| format!("{} {} {}", 1_700_000_000 + rng.below(3), if rng.below(6) == 0 { rng.below(50) } else { block }, rng.below(3));
    let text = match rng.below(24) {
        0 => { *block += 1; format!("%begin {}", stamp(rng, *block)) }
        1 | 2 => format!("%end {}", stamp(rng, *block)),
        3 => format!("%error {}", stamp(rng, *block)),
        4 => format!("%session-changed {} {}", id(rng, '$'), rng.pick(&["work", "", "a b", "\u{1b}[31m"])),
        5 => format!("%window-add {}", id(rng, '@')),
        6 => format!("%window-close {}", id(rng, '@')),
        7 => format!("%window-renamed {} {}", id(rng, '@'), rng.pick(&["w", "", "x;y"])),
        8 => format!("%layout-change {} {} {} {}", id(rng, '@'), layout(rng, 0), layout(rng, 0), rng.pick(&["*", "-", "", "Z"])),
        9 => format!("%window-pane-changed {} {}", id(rng, '@'), id(rng, '%')),
        10 => format!("%output {} {}", id(rng, '%'), rng.pick(&["hello\\015\\012", "\\033]52;c;aGk=\\007", "", "\\377\\0"])),
        11 => format!("%extended-output {} {} : data", id(rng, '%'), rng.below(1000)),
        12 => format!("%sessions-changed"),
        13 => format!("%unlinked-window-add {}", id(rng, '@')),
        14 => format!("%pane-mode-changed {}", id(rng, '%')),
        15 => format!("%paste-buffer-changed {}", rng.pick(&["buffer0", "../x", "a b", ""])),
        16 => format!("%subscription-changed {} {} {} {} {} : {}", rng.pick(&["dispatch", "x"]), id(rng, '$'), id(rng, '@'), rng.below(4), id(rng, '%'), rng.pick(&["1", "", "%9|1|1"])),
        17 => format!("%client-session-changed /dev/ttys001 {} work", id(rng, '$')),
        18 => format!("%exit {}", rng.pick(&["", "detached", "server exited"])),
        // Reply lines, as the queries' formats put them.
        19 | 20 => format!("{}|{}|{}", id(rng, '%'), rng.below(70_000), rng.below(70_000)),
        21 => format!("{}|{}|{}|{}", id(rng, '@'), id(rng, '$'), rng.pick(&["name", ""]), layout(rng, 0)),
        22 => "x".repeat(rng.below(70_000) as usize),
        _ => String::from_utf8_lossy(&(0..rng.below(40)).map(|_| rng.next() as u8).collect::<Vec<_>>()).into_owned(),
    };
    text.into_bytes()
}

/// What the adapter holds: within its caps.
fn bounded(model: &Model, tmux: &Tmux, what: &str) -> usize {
    let panes = model.nodes().values().filter(|node| matches!(node.body, Body::Pane(_))).count();
    assert!(tmux.keys.ids().count() <= NODES, "{what}: {} keys", tmux.keys.ids().count());
    assert!(panes <= NODES, "{what}: {panes} panes");
    assert!(model.free() >= crate::RESERVE, "{what}: the stream took the host's reserve");
    assert!(tmux.early.len() <= EARLY, "{what}: {} early lines", tmux.early.len());
    assert!(tmux.reply.2.len() <= REPLY + (1 << 17), "{what}: a reply of {} bytes", tmux.reply.2.len());
    tmux.keys.ids().count()
}

#[test]
fn random_control_streams_never_panic_and_stay_bounded() {
    let commands = [r##"list-panes -s -F "#{pane_id}|#{pane_width}|#{pane_height}""##, "list-windows -a", "display-message -p '#{session_id}'", "refresh-client -B dispatch:%*:#{pane_id}", "show-buffer -b buffer0"];
    let mut keyed = 0;
    for case in 0..48u64 {
        let seed = 0x7a5e_ed00 + case;
        let mut rng = Rng(seed);
        let mut model = Model::new();
        let mut tmux = Tmux::new(case % 2 == 1, backend(&mut model, "tmux"));
        let mut out = Vec::new();
        tmux.start(&mut model, &mut out);
        // Mostly a stream that knows its session, as a live one does after its first lines.
        if case % 4 != 0 { let _ = tmux.receive(&mut model, Channel::Control, b"%session-changed $1 work", &mut out); }
        let mut block = 0;
        for at in 0..600 {
            if rng.below(4) == 0 { tmux.sent(Channel::Control, rng.pick(&commands).as_bytes()); }
            let line = line(&mut rng, &mut block);
            let what = format!("seed {seed:#x}, case {case}, line {at}: {:?}", String::from_utf8_lossy(&line[..line.len().min(120)]));
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = tmux.receive(&mut model, Channel::Control, &line, &mut out);
                if rng.below(16) == 0 { let _ = tmux.receive(&mut model, Channel::Pane(1), b"data", &mut out); }
                out.clear();
                model.commit();
            }));
            if let Err(panic) = went { eprintln!("tmux fuzz failed: {what}"); std::panic::resume_unwind(panic) }
            keyed = keyed.max(bounded(&model, &tmux, &what));
        }
    }
    assert!(keyed > 1, "the streams made no nodes: the cases do not reach the adapter's model");
    eprintln!("tmux fuzz: at most {keyed} keys in one stream");
}
