use super::*;

/// What a project's settings file or a transcript line can hold, parsed on a thread with a worker's stack (2 MiB; the
/// helper reads transcripts on such threads, parts/files/work.rs): an error past `DEPTH`, never a stack overflow.
fn on_worker<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(2 << 20).spawn(run).unwrap().join().unwrap()
}

#[test]
fn nesting_past_the_limit_is_an_error_not_an_overflow() {
    for text in ["[".repeat(1 << 20), "{\"a\":".repeat(1 << 18), format!("{}1{}", "[".repeat(DEPTH + 1), "]".repeat(DEPTH + 1))] {
        let parsed = on_worker(move || Json::parse(&text));
        assert!(parsed.is_err_and(|why| why.contains("nested deeper")), "deep text is refused");
    }
}

#[test]
fn nesting_up_to_the_limit_reads_and_writes_back() {
    let text = format!("{}{}", "[".repeat(DEPTH), "]".repeat(DEPTH));
    let (written, pretty) = on_worker(move || {
        let value = Json::parse(&text).expect("the deepest allowed nesting reads");
        (value.write() == text, Json::parse(&value.write_pretty(false)).is_ok())
    });
    assert!(written && pretty);
    let object = format!("{}1{}", "{\"a\":".repeat(DEPTH), "}".repeat(DEPTH));
    assert_eq!(on_worker(move || Json::parse(&object).map(|v| v.write())), Ok(format!("{}1{}", "{\"a\":".repeat(DEPTH), "}".repeat(DEPTH))));
}

#[test]
fn a_built_value_past_the_limit_writes_null_there() {
    let mut value = Json::Number(1);
    for _ in 0..DEPTH + 2 { value = Json::List(vec![value]); }
    let written = value.write();
    assert_eq!(written, format!("{}null{}", "[".repeat(DEPTH), "]".repeat(DEPTH)));
    assert!(Json::parse(&written).is_ok() && Json::parse(&value.write_pretty(false)).is_ok());
}

/// Seeded random JSON (deep nesting, truncation mid-token, escapes, huge numbers and strings, junk): `parse`
/// never panics or recurses past its bound, and what it reads it writes back to text that reads the same. A failure
/// names the seed and the case.
#[test]
fn random_json_never_panics_and_reads_back() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 { self.0 ^= self.0 >> 12; self.0 ^= self.0 << 25; self.0 ^= self.0 >> 27; self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) }
        fn below(&mut self, n: u64) -> u64 { if n == 0 { 0 } else { self.next() % n } }
    }
    fn value(rng: &mut Rng, depth: u32, out: &mut String) {
        match if depth > 40 { rng.below(5) } else { rng.below(9) } {
            0 => out.push_str(["null", "true", "false", "nul", "tru"][rng.below(5) as usize]),
            1 => out.push_str(["0", "-1", "9223372036854775807", "9223372036854775808", "-9223372036854775809", "1e400", "1.5e-7", "-", "01", "1e", ".5"][rng.below(11) as usize]),
            2 => { out.push('"'); out.push_str(["", "a", "\\u0000", "\\ud800", "\\udc00\\ud800", "\\u12", "\\x", "\\\"", "é", "\u{1f600}", "\\/"][rng.below(11) as usize]); if rng.below(8) != 0 { out.push('"') } }
            3 => out.push_str(&"x".repeat(rng.below(3000) as usize)),
            4 => (0..rng.below(2000)).for_each(|_| out.push(['[', '{', '"', ':', ','][rng.below(5) as usize])),
            5 | 6 => { out.push('['); for at in 0..rng.below(5) { if at > 0 { out.push(',') } value(rng, depth + 1, out) } if rng.below(10) != 0 { out.push(']') } }
            _ => { out.push('{'); for at in 0..rng.below(5) { if at > 0 { out.push(',') } out.push_str(["\"k\"", "\"\"", "k", "\"a\\u0000\""][rng.below(4) as usize]); out.push(':'); value(rng, depth + 1, out) } if rng.below(10) != 0 { out.push('}') } }
        }
    }
    for case in 0..3000u64 {
        let seed = 0x150_0000 + case;
        let mut rng = Rng(seed);
        let mut text = String::new();
        // Nesting far past the bound now and then, opened and closed.
        if rng.below(20) == 0 { let n = 100 + rng.below(100_000) as usize; text.push_str(&"[".repeat(n)); text.push_str(&"]".repeat(rng.below(n as u64 + 1) as usize)); }
        value(&mut rng, 0, &mut text);
        if rng.below(4) == 0 { let mut cut = rng.below(text.len() as u64 + 1) as usize; while !text.is_char_boundary(cut) { cut -= 1 } text.truncate(cut); }
        let read = std::panic::catch_unwind(|| Json::parse(&text));
        let Ok(read) = read else { panic!("json fuzz: seed {seed:#x}, case {case} panicked") };
        if let Ok(value) = read {
            assert_eq!(Json::parse(&value.write()).as_ref(), Ok(&value), "json fuzz: seed {seed:#x}, case {case} does not read back");
        }
    }
}
