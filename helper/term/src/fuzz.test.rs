//! Seeded random terminal input (escape sequences of every family, kitty graphics, clipboard (OSC 52 and
//! kitty's 5522), notifications, status, DCS, broken and cut sequences, wide and combining text) interleaved with
//! resizes: no panic, every reply bounded, the scrollback, the image quota, the image being loaded and the event log
//! within their configured budgets, and the snapshot consistent. A failure names the seed, the case and the step.
use crate::{Config, Term};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) }
    fn below(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str { items[self.below(items.len() as u64) as usize] }
}

/// A number at an edge: what parameters overflow, wrap or index with.
fn number(rng: &mut Rng) -> String {
    [0u64, 1, 2, 9, 80, 255, 256, 9999, 10_000, 65_535, 65_536, 4_294_967_295, 4_294_967_296, u64::MAX][rng.below(14) as usize].to_string()
}

fn sequence(rng: &mut Rng) -> Vec<u8> {
    let n = |rng: &mut Rng| number(rng);
    let text = match rng.below(26) {
        0 => format!("\x1b[{};{}H", n(rng), n(rng)),
        1 => format!("\x1b[{}{}", n(rng), rng.pick(&["A", "B", "C", "D", "J", "K", "L", "M", "P", "S", "T", "X", "@", "b", "g", "r", "s"])),
        2 => format!("\x1b[{};{}r", n(rng), n(rng)),
        3 => format!("\x1b[{}{}", rng.pick(&["?", "", ">", "="]), [n(rng), n(rng), n(rng)].join(";")) + rng.pick(&["h", "l", "m", "n", "c", "q", "t", "u", "$p", " q"]),
        4 => format!("\x1b[38;2;{};{};{}m\x1b[48;5;{}m\x1b[58:2::{}:{}:{}m", n(rng), n(rng), n(rng), n(rng), n(rng), n(rng), n(rng)),
        5 => format!("\x1b[?{}h", rng.pick(&["3", "6", "7", "25", "47", "69", "1000", "1006", "1049", "2004", "2026", "2048"])),
        6 => format!("\x1b[{};{};{};{}$x", n(rng), n(rng), n(rng), n(rng)),
        7 => format!("\x1b]52;c;{}\x07", rng.pick(&["aGVsbG8=", "?", "", "!!!", &"QUFB".repeat(5000)])),
        8 => format!("\x1b]5522;type=write:id={};mime=text/plain\x1b\\\x1b]5522;type=wdata:id={};{}\x1b\\", n(rng), n(rng), "QUFB".repeat(rng.below(3000) as usize)),
        9 => format!("\x1b_Ga={},i={},f={},s={},v={},m={};{}\x1b\\", rng.pick(&["t", "T", "p", "d", "q", "f", "a", "c"]), n(rng), rng.pick(&["24", "32", "100", "7"]), n(rng), n(rng), rng.below(2), rng.pick(&["AAAA", "", "!!", &"AAAA".repeat(2000)])),
        10 => format!("\x1b_Ga=d,d={},x={},y={},i={}\x1b\\", rng.pick(&["a", "A", "i", "R", "r", "z", "x", "y", "n"]), n(rng), n(rng), n(rng)),
        11 => format!("\x1b_Ga=p,i={},p={},c={},r={},x={},y={},z={}\x1b\\", n(rng), n(rng), n(rng), n(rng), n(rng), n(rng), n(rng)),
        12 => format!("\x1b]{};{}\x07", rng.pick(&["0", "1", "2", "7", "8", "9", "10", "11", "12", "22", "104", "133", "777", "1337", "9;4", "3008", "21"]), rng.pick(&["title", "file://host/tmp/x", "", "rgb:ff/ff/ff", "?", "A;redraw=0", &"x".repeat(5000), "\u{9b}31m"])),
        13 => format!("\x1b]4;{};rgb:{}/{}/{}\x1b\\", n(rng), n(rng), n(rng), n(rng)),
        14 => format!("\x1bP{}\x1b\\", rng.pick(&["+q436F;544E", "$q\"p", "$qm", "1000p", "tmux;\x1b\x1b]0;x\x07", "=1s", &"+q".repeat(3000)])),
        15 => format!("\x1b{}", rng.pick(&["7", "8", "c", "D", "E", "H", "M", "#8", "(0", ")B", "*A", "n", "o", "=", ">", "N", "O", "%G", "Z"])),
        16 => rng.pick(&["\u{301}\u{301}\u{301}", "👩‍👩‍👧‍👦", "中文字", "\u{200d}", "\u{fe0f}", "e\u{301}", "\t\t", "\r\n", "\x08\x08", "\x07", "\x0e\x0f", "\u{1f1fa}\u{1f1f8}"]).to_string(),
        17 => "x".repeat(rng.below(400) as usize),
        18 => "line\r\n".repeat(rng.below(200) as usize),
        19 => format!("\x1b[{}", n(rng)),
        20 => format!("\x1b]{}", rng.pick(&["0;cut", "52;c;", "1337;File="])),
        21 => format!("\x1bP{}", rng.pick(&["+q", "$q", ""])),
        22 => format!("\x1b_G{}", rng.pick(&["a=t", "", "i=1"])),
        23 => format!("\x1b[{};{}t", rng.pick(&["14", "16", "18", "21", "22", "23", "8"]), n(rng)),
        24 => format!("\x1b[{}*x\x1b[{};{};{};{};{}$r", n(rng), n(rng), n(rng), n(rng), n(rng), n(rng)),
        _ => return (0..rng.below(64)).map(|_| rng.next() as u8).collect(),
    };
    text.into_bytes()
}

#[test]
fn random_terminal_input_never_panics_and_stays_within_its_budgets() {
    for case in 0..40u64 {
        let seed = 0x7e57_0000 + case;
        let mut rng = Rng(seed);
        let config = Config { cols: 1 + rng.below(200) as u16, rows: 1 + rng.below(60) as u16, scrollback: [0, 4096, 1 << 20][rng.below(3) as usize],
            scrollback_lines: [None, Some(0), Some(50)][rng.below(3) as usize], events: 64, images: [0, 64 << 10, Config::IMAGES][rng.below(3) as usize],
            checksum: (rng.below(2) == 0).then_some(0), ..Config::default() };
        let (budget, images, events) = (config.scrollback, config.images, config.events);
        let mut term = Term::new(config);
        for step in 0..400 {
            let what = format!("seed {seed:#x}, case {case}, step {step}");
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let reply = if rng.below(12) == 0 {
                    let (cols, rows) = ([1u16, 2, 80, 132, 300, 4096][rng.below(6) as usize], [1u16, 2, 24, 100, 1000][rng.below(5) as usize]);
                    (Vec::new(), term.resize(cols, rows))
                } else {
                    let input: Vec<u8> = (0..1 + rng.below(4)).flat_map(|_| sequence(&mut rng)).collect();
                    // Fed whole or split at a random byte (sequences cut across reads).
                    let at = rng.below(input.len() as u64 + 1) as usize;
                    let mut reply = term.feed(&input[..at]);
                    reply.extend(term.feed(&input[at..]));
                    (input, reply)
                };
                // A reply is the input's answer: bounded by it (XTGETTCAP, DECRQCRA and reports at most a few KiB each).
                assert!(reply.1.len() <= 64 * 1024 + 8 * reply.0.len(), "{what}: a reply of {} bytes to {} input bytes", reply.1.len(), reply.0.len());
                let snapshot = term.snapshot();
                let d = &snapshot.frame.display;
                assert!(d.x < d.cols.max(1) && d.y < d.rows.max(1), "{what}: the cursor {}x{} outside {}x{}", d.x, d.y, d.cols, d.rows);
                for buffer in 0..2 {
                    let graphics = &term.buffers[buffer].graphics;
                    assert!(graphics.total <= images, "{what}: images take {} past a {images}-byte quota", graphics.total);
                    assert!(graphics.loading.as_ref().map_or(0, |loading| loading.data.len()) <= images.max(1 << 16), "{what}: an image loading past the quota");
                }
                assert!(term.scrollback.held() <= budget, "{what}: the scrollback holds {} past {budget}", term.scrollback.held());
                assert!(term.events.range().1 - term.events.range().0 <= events as u64, "{what}: the event log past its limit");
            }));
            if let Err(panic) = went { eprintln!("terminal fuzz failed: seed {seed:#x}, case {case}, step {step}"); std::panic::resume_unwind(panic) }
        }
    }
}
