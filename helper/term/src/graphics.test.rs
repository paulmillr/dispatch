use crate::fixture;
use crate::{At, Config, Placement, Snapshot, Term, Unit};

/// A placement as the transcript gives it (ghostty/src/kitty.rs `Shown::line`, libghostty-vt's render info): ids, the
/// viewport column and row when on the screen, virtual, z, cell offset, crop and columns/rows as given, cells and
/// pixels taken, the source rectangle drawn, the image's size. Cells are 10x20 pixels, as the tool sets them.
fn line(snapshot: &Snapshot, placement: &Placement) -> String {
    let cell = (10, 20);
    let (cols, rows) = placement.cells(cell);
    let display = &snapshot.frame.display;
    let at = snapshot.at(placement).filter(|(x, y)| {
        i64::from(*y) + i64::from(rows) > 0 && *y < i32::from(display.rows) && i64::from(*x) + i64::from(cols) > 0 && *x < i32::from(display.cols)
    });
    let numbers = |values: &[u32]| values.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
    let (width, height) = placement.pixels(cell);
    format!(
        "placement {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        placement.image.id,
        placement.placement,
        at.map_or("- -".into(), |(x, y)| format!("{x} {y}")),
        u8::from(placement.at == At::Virtual),
        placement.z,
        placement.offset.0,
        placement.offset.1,
        numbers(&placement.crop),
        numbers(&[placement.size.0, placement.size.1]),
        cols,
        rows,
        width,
        height,
        numbers(&placement.drawn()),
        numbers(&[placement.image.width, placement.image.height]),
    )
}

/// The placements of the screen shown, as libghostty-vt's iterator gives them (sorted by these fields).
fn lines(term: &Term) -> Vec<String> {
    let snapshot = term.snapshot();
    let mut out: Vec<(Vec<i64>, String)> = snapshot.placements[usize::from(snapshot.frame.display.alt)].iter().map(|placement| {
        let line = line(&snapshot, placement);
        let key = line.split(' ').skip(1).map(|word| word.parse().unwrap_or(i64::MIN)).collect();
        (key, line)
    }).collect();
    out.sort();
    out.into_iter().map(|(_, line)| line).collect()
}

/// The kitty graphics replies among `bytes`.
fn replies(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.match_indices("\x1b_G").map(|(at, _)| &text[at..at + text[at..].find("\x1b\\").map_or(text.len() - at, |end| end + 2)]).collect()
}

/// fixtures/kitty.expected is libghostty-vt's transcript (ghostty/, `kitty` mode) of kitty.stream's cases, pi showing
/// images and claude's probe: after each resize and each piece that changed the placements or wrote a reply, the kitty
/// replies and every placement of the screen shown. This crate's terminal gives the same transcript.
fn upstream(name: &str) {
    let expected = std::fs::read_to_string(format!("{}/fixtures/{name}.expected", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut got = String::new();
    for name in expected.lines().filter_map(|line| line.strip_prefix("stream ")) {
        got += &format!("stream {name}\n");
        let path = if std::path::Path::new(&format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).exists() { name.to_string() } else { format!("apps/{name}") };
        let (mut term, mut config, mut last, mut pieces): (Option<Term>, Config, Vec<String>, usize) = (None, Config { images: Config::IMAGES, ..Config::default() }, Vec::new(), 0);
        for record in fixture::read(&path) {
            let head = match (record.kind.as_str(), &mut term) {
                ("case", _) => {
                    (term, config, last) = (None, Config { images: Config::IMAGES, ..Config::default() }, Vec::new());
                    got += &format!("case {}\n", record.words.join(" "));
                    continue;
                }
                ("images", _) => {
                    config.images = record.number(0);
                    let Some(term) = &mut term else { continue };
                    term.set_images(config.images);
                    (format!("images {}", config.images), String::new())
                }
                ("scrollback", _) => {
                    config.scrollback = record.number(0);
                    continue;
                }
                ("size", None) => {
                    term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, ..config.clone() }));
                    (format!("size {} {}", record.number(0), record.number(1)), String::new())
                }
                ("size", Some(term)) => {
                    let replies = replies(&term.resize(record.number(0) as u16, record.number(1) as u16));
                    (format!("size {} {}", record.number(0), record.number(1)), replies)
                }
                ("out", Some(term)) => {
                    pieces += 1;
                    let replies = replies(&term.feed(&record.bytes));
                    (format!("piece {pieces} {replies:?}"), replies)
                }
                _ => continue,
            };
            let now = lines(term.as_ref().unwrap());
            if now != last || !head.1.is_empty() || head.0.starts_with("size") {
                got += &format!("{}\n", head.0);
                for line in &now {
                    got += &format!("{line}\n");
                }
            }
            last = now;
        }
    }
    assert_eq!(got, expected);
}

#[test]
fn placements_and_replies_are_ghosttys() {
    upstream("kitty");
}

#[test]
fn image_limits_match_upstream() {
    upstream("limits");
}

/// The bytes a placement names are the image as the program sent it, decoded from base64 once: here the files pi read
/// (the app's icons, their SHA-256 by sha256sum), each held once however many images show it.
#[test]
fn images_are_the_bytes_sent() {
    let (mut term, mut seen) = (None::<Term>, std::collections::BTreeSet::new());
    for record in fixture::read("apps/pi-image.stream") {
        match (record.kind.as_str(), &mut term) {
            ("size", None) => term = Some(Term::new(Config { cols: record.number(0) as u16, rows: record.number(1) as u16, images: Config::IMAGES, ..Config::default() })),
            ("size", Some(term)) => drop(term.resize(record.number(0) as u16, record.number(1) as u16)),
            ("out", Some(term)) => {
                term.feed(&record.bytes);
                for unit in term.changes(0) {
                    if let Unit::Placement(placement) = unit {
                        let bytes = term.blob(&placement.image.hash).expect("a placement's bytes");
                        assert_eq!(crate::hash(&bytes), placement.image.hash);
                        assert_eq!(bytes.len(), placement.image.size as usize);
                        seen.insert((placement.image.id, hex(&placement.image.hash)));
                    }
                }
            }
            _ => {}
        }
    }
    let icon = "8b835d6e2423792d36032150c2de9303b56194c79981cdfdb27b2bed9ea2e207";
    let small = "03821cbdbb864dc362861b9feb121df357fa2455c0a60b16ea4dd6c79423e9ff";
    let want: std::collections::BTreeSet<(u32, String)> =
        [(4075017209, icon), (4171724294, small), (3810268265, icon)].into_iter().map(|(id, hash)| (id, hash.to_string())).collect();
    assert_eq!(seen, want);
    // One copy of the icon for its two ids.
    let snapshot = term.unwrap().snapshot();
    let hashes: std::collections::BTreeSet<String> = snapshot.images.keys().map(|hash| hex(hash)).collect();
    let placed: std::collections::BTreeSet<String> = snapshot.placements.iter().flatten().map(|placement| hex(&placement.image.hash)).collect();
    assert_eq!(hashes, placed);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The icon's transmission as kitty.stream's first case sends it (`ESC _ G a=T,f=100,i=7,c=4,r=3;... ESC \`), with
/// other controls.
fn icon(controls: &str) -> String {
    let record = fixture::read("kitty.stream").into_iter().find(|record| record.kind == "out").unwrap();
    let text = String::from_utf8(record.bytes).unwrap();
    let payload = &text[text.find(';').unwrap() + 1..text.find("\x1b\\").unwrap()];
    format!("\x1b_G{controls};{payload}\x1b\\")
}

/// Without graphics (a stock mosh client), a placement's area shows a label (`[image WxH]`, `[image]` where that does
/// not fit its width, a shade where neither does) on its first row on the screen, where those cells are all empty
/// (never over the program's text; the first placement's label first); unicode placeholder cells are blank. With
/// graphics the cells stay as they are.
#[test]
fn without_graphics_a_placement_is_a_label() {
    let mut term = Term::new(Config { cols: 30, rows: 6, images: Config::IMAGES, ..Config::default() });
    let output = [
        "\x1b[2;3H".to_string(), icon("a=T,f=100,i=7,c=16,r=3,C=1"), "\x1b[4;21H".into(), icon("a=p,i=7,c=8,r=2,C=1"),
        "\x1b[5;27H".into(), icon("a=p,i=7,c=3,r=1,C=1"), "\x1b[1;5H".into(), icon("a=p,i=7,c=4,r=2,C=1"), "\x1b[1;6Hab".into(),
        "\x1b[6;1H".into(), icon("a=T,i=8,f=100,U=1,c=2,r=1,q=2"), "\x1b[38;5;8m\u{10EEEE}\u{305}\u{305}\u{10EEEE}\u{305}\u{30D}\x1b[m end".into(),
    ].concat();
    term.feed(output.as_bytes());
    let snapshot = term.snapshot();
    let text = |snapshot: &Snapshot| -> Vec<String> {
        snapshot.buffers[0].iter().map(|row| row.line.cells.iter().map(|cell| if cell.text == 0 { " ".into() } else { row.line.text(*cell) }).collect::<String>()).collect()
    };
    let palette = crate::term::Colors::default().palette;
    let degraded = crate::degrade(&snapshot, &crate::Target::MOSH, &palette);
    let want = [
        "     ab                       ",
        "  [image 32x32]               ",
        "                              ",
        "                    [image]   ",
        "                          ▒▒▒ ",
        "   end                        ",
    ];
    assert_eq!((text(&degraded), degraded.placements.clone(), text(&crate::degrade(&snapshot, &crate::Target::FULL, &palette))),
        (want.map(String::from).to_vec(), [Vec::new(), Vec::new()], text(&snapshot)));
}

/// Kitty commands shuffled, damaged and made up: whole pieces of kitty.stream's cases and of pi showing images in random
/// order (a quarter cut short, a quarter with a byte changed), and commands of random keys and values (half with the
/// icon as payload), into terminals of random small sizes, scrollbacks and image limits that resize at random. Nothing
/// panics, every placement's bytes are held under their hash, and both a new terminal fed the render of each state and
/// a replica given its units and bytes show that state.
#[test]
fn shuffled_damaged_and_made_up_commands_keep_the_state_whole() {
    let pieces: Vec<Vec<u8>> = ["kitty.stream", "apps/pi-image.stream"].iter().flat_map(|name| fixture::read(name))
        .filter(|record| record.kind == "out").map(|record| record.bytes).collect();
    let keys = b"aitTpdqfsvxyzwhcrXYCUPQHVImoSOAz=,;-0123456789";
    let mut generator = fixture::Random(0x9E3779B97F4A7C15);
    let mut random = |n: u64| generator.below(n);
    let mut wrong = Vec::new();
    for round in 0..30 {
        let config = Config { cols: 1 + random(30) as u16, rows: 1 + random(12) as u16, scrollback: [0, 50][random(2) as usize], images: [Config::IMAGES, 1 << 14][random(2) as usize], ..Config::default() };
        let mut term = Term::new(config);
        for step in 0..40 {
            let mut piece = pieces[random(pieces.len() as u64) as usize].clone();
            match random(4) {
                0 => piece.truncate(random(piece.len() as u64) as usize),
                1 => {
                    let at = random(piece.len() as u64) as usize;
                    piece[at] = random(256) as u8;
                }
                2 => {
                    let controls: String = (0..random(30)).map(|_| char::from(keys[random(keys.len() as u64) as usize])).collect();
                    piece = if random(2) == 0 { icon(&controls).into_bytes() } else { format!("\x1b_G{controls}\x1b\\").into_bytes() };
                }
                _ => {}
            }
            term.feed(&piece);
            if random(8) == 0 {
                term.resize(1 + random(30) as u16, 1 + random(12) as u16);
            }
            let state = term.snapshot();
            let held = state.placements.iter().flatten().all(|placement| state.images.get(&placement.image.hash).is_some_and(|bytes| crate::hash(bytes) == placement.image.hash));
            let display = &state.frame.display;
            let mut other = Term::new(Config { cols: display.cols, rows: display.rows, images: Config::IMAGES, ..Config::default() });
            other.feed(&crate::render::render(None, &state, &crate::Target::FULL, &Config::default()));
            let mut replica = crate::Replica::new();
            for unit in term.changes(0) {
                replica.apply(unit);
            }
            for bytes in state.images.values() {
                replica.put(bytes.to_vec());
            }
            if !held || other.snapshot().view() != state.view() || replica.snapshot().map(|snapshot| snapshot.view()) != Some(state.view()) {
                wrong.push((round, step));
                break;
            }
        }
    }
    assert_eq!(wrong, Vec::new());
}

/// A resize gives history new positions and can evict some immediately under the byte budget. Placements on those
/// rows go at that resize, including relative children; no later operation may find an anchor below the floor.
#[test]
fn history_images_follow_retained_rows_after_resize() {
    let mut output = Vec::new();
    for record in fixture::read("seq.stream").into_iter().filter(|record| record.kind == "out") {
        output.extend(record.bytes);
        if output.iter().filter(|byte| **byte == b'\n').count() >= 3 { break; }
    }
    let end = output.iter().enumerate().filter(|(_, byte)| **byte == b'\n').nth(2).unwrap().0 + 1;
    for budget in [0, 1, 50, 1024] {
        let mut term = Term::new(Config { cols: 8, rows: 4, scrollback: budget, images: Config::IMAGES, ..Config::default() });
        term.feed(icon("a=T,f=100,i=7,c=1,r=1,C=1").as_bytes());
        assert_eq!(term.snapshot().placements.map(|placements| placements.len()), [1, 0]);
        term.feed(&output[..end]);
        for rows in [1, 5, 2, 1] {
            term.resize(8, rows);
            let snapshot = term.snapshot();
            let mut expected = snapshot.placements.clone();
            expected[0].retain(|placement| !matches!(placement.at, At::History { position, .. } if position < snapshot.frame.scrollback.0));
            assert_eq!(snapshot.placements, expected, "budget {budget}, rows {rows}");
        }
    }
}

/// Bytes allocated on this thread (the tests' allocator counts them: a payload's cost is measured, other tests' threads
/// apart).
struct Counting;

thread_local! {
    static ALLOCATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// SAFETY: the system allocator's, with a count beside it.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|bytes| bytes.set(bytes.get() + layout.size()));
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// An image's bytes (`Term::image`, what a viewer's files read serves) are only an image's a buffer holds: not a
/// clipboard's (`Term::blob` names both), and not an image's once it is deleted.
#[test]
fn an_image_is_never_a_clipboards_bytes() {
    let mut term = Term::new(Config { cols: 20, rows: 5, images: Config::IMAGES, ..Config::default() });
    term.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7,q=2;/wAA/w==\x1b\\\x1b]52;c;Y29weQ==\x07");
    let image = term.snapshot().placements[0][0].image.hash;
    let copy = term.events(0).find_map(|unit| match unit {
        Unit::Event { event: crate::Event::Copy { contents, .. }, .. } => Some(contents[0].hash),
        _ => None,
    }).expect("the program's copy");
    let held = |term: &Term, hash| (term.blob(&hash).map(|bytes| bytes.to_vec()), term.image(&hash).map(|bytes| bytes.to_vec()));
    assert_eq!((held(&term, image), held(&term, copy)), ((Some(vec![255, 0, 0, 255]), Some(vec![255, 0, 0, 255])), (Some(b"copy".to_vec()), None)));
    term.feed(b"\x1b_Ga=d,d=I,i=7,q=2\x1b\\");
    assert_eq!(term.image(&image), None);
}

/// The images switch (`Term::set_images`, the host's for a pane no viewer of which takes images): off, kitty graphics
/// commands do what they do in a terminal without image support (the same replies and state: none, nothing kept, the
/// cursor where it was; images held before gone) and cost nothing that grows with their payload (no decoding, no
/// reading, no keeping); on again, what they do in a terminal with support in the same state.
#[test]
fn images_switch_off_then_on() {
    let case = |name: &str| -> ((u16, u16), Vec<u8>) {
        let records = fixture::read("kitty.stream");
        let at = records.iter().position(|record| record.kind == "case" && record.words.join(" ") == name).unwrap();
        let size = (records[at + 1].number(0) as u16, records[at + 1].number(1) as u16);
        (size, records[at + 2..].iter().take_while(|record| record.kind == "out").flat_map(|record| record.bytes.clone()).collect())
    };
    let ((cols, rows), bytes) = case("transmit");
    let config = |images: usize| Config { cols, rows, images, ..Config::default() };
    let shown = |term: &Term| term.snapshot().view();
    // On, then off: what was shown goes.
    let mut switched = Term::new(config(Config::IMAGES));
    switched.feed(&bytes);
    let held = !switched.snapshot().placements.iter().all(Vec::is_empty);
    switched.set_images(0);
    let gone = switched.snapshot().placements.iter().all(Vec::is_empty);
    // Off: as without support, from the same state.
    let mut without = Term::restore(config(0), &switched.snapshot());
    let off = (switched.feed(&bytes), shown(&switched));
    let none = (without.feed(&bytes), shown(&without));
    // On again: as with support, from the same state.
    switched.set_images(Config::IMAGES);
    let mut with = Term::restore(config(Config::IMAGES), &switched.snapshot());
    let on = (switched.feed(&bytes), shown(&switched));
    let support = (with.feed(&bytes), shown(&with));
    // A payload's cost off and on: an image of 1 and of 4 MiB of base64.
    let cost = |images: usize, payload: usize| {
        let mut term = Term::new(config(images));
        let image = [b"\x1b_Ga=T,f=24,s=1024,v=1024,i=1;".as_slice(), &vec![b'A'; payload], b"\x1b\\"].concat();
        let before = ALLOCATED.with(std::cell::Cell::get);
        term.feed(&image);
        ALLOCATED.with(std::cell::Cell::get) - before
    };
    let (small, large) = (cost(0, 1 << 20), cost(0, 4 << 20));
    let decoded = cost(Config::IMAGES, 4 << 20);
    assert_eq!((held, gone, off, on, small, decoded > 3 << 20), (true, true, none, support, large, true));
}
