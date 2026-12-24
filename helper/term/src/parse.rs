//! Bytes to actions, as Ghostty's parser (its Parser.zig table with stream.zig's changes; the Swift port's Stream.swift):
//! a state kept between inputs, so a sequence cut anywhere means the same. Text in ground state is UTF-8 (each invalid
//! maximal subpart one U+FFFD; C1 code points ignored); runs of text are handed over whole.

/// What the parser hands over. `inter`: the intermediates and private marker, first one highest (`b'?'` for `CSI ? ...`).
pub(crate) trait Handler {
    /// Printable ASCII (0x20..=0x7F), each byte one character.
    fn ascii(&mut self, run: &[u8]);
    fn print(&mut self, point: u32);
    fn execute(&mut self, byte: u8);
    fn esc(&mut self, inter: u32, last: u8);
    fn csi(&mut self, params: &[u16], colons: u32, inter: u32, last: u8);
    /// A whole OSC string; `bell`: it ended with BEL (a reply ends the same way).
    fn osc(&mut self, data: &[u8], bell: bool);
    /// A whole DCS string (its payload capped).
    fn dcs(&mut self, params: &[u16], inter: u32, last: u8, data: &[u8]);
    /// An SOS, PM or APC string starts (Ghostty reads all three as APC), its bytes come in runs, it ends.
    fn apc_start(&mut self);
    fn apc(&mut self, data: &[u8]);
    fn apc_end(&mut self);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Ground,
    Escape,
    EscapeIntermediate,
    CsiEntry,
    CsiParam,
    CsiIntermediate,
    CsiIgnore,
    DcsEntry,
    DcsParam,
    DcsIntermediate,
    DcsPassthrough,
    DcsIgnore,
    Osc,
    /// SOS, PM, APC: handed over.
    String,
}

const PARAMS: usize = 24;
/// OSC strings with more than this after their number are dropped (Ghostty's buffers less the NUL its parsers end
/// them with: 2048 bytes, clipboard writes 8 MiB);
/// DCS strings past theirs (XTGETTCAP's 1 MiB, Ghostty's; others are only answered short).
const OSC: usize = 2047;
const CLIPBOARD: usize = (8 << 20) - 1;
const DCS: usize = 4096;
const XTGETTCAP: usize = 1 << 20;

#[derive(Clone)]
pub(crate) struct Parser {
    state: State,
    inter: u32,
    inters: u8,
    params: [u16; PARAMS],
    count: usize,
    colons: u32,
    acc: u16,
    digits: bool,
    utf8: Decoder,
    data: Vec<u8>,
    dropped: bool,
}

impl Parser {
    pub fn new() -> Parser {
        Parser {
            state: State::Ground,
            inter: 0,
            inters: 0,
            params: [0; PARAMS],
            count: 0,
            colons: 0,
            acc: 0,
            digits: false,
            utf8: Decoder::default(),
            data: Vec::new(),
            dropped: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8], h: &mut impl Handler) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == State::Ground && self.utf8.pending == 0 {
                if bytes[i] < 0x20 {
                    // A C0 control: ESC starts a sequence (a whole CSI one at once), the others act.
                    if bytes[i] == 0x1B {
                        let taken = self.csi(&bytes[i..], h);
                        if taken > 0 {
                            i += taken;
                            continue;
                        }
                        self.enter(State::Escape);
                    } else {
                        h.execute(bytes[i]);
                    }
                    i += 1;
                    continue;
                }
                // The run of printable ASCII (0x20..=0x7F) starting here, else of text (no C0 control).
                let ascii = crate::vector::ascii(&bytes[i..]);
                if ascii > 0 {
                    h.ascii(&bytes[i..i + ascii]);
                    i += ascii;
                    continue;
                }
                let text = crate::vector::text(&bytes[i..]);
                // Well-formed UTF-8 of a run goes at once; what is cut or invalid goes through the decoder.
                let slice = &bytes[i..i + text];
                let run = std::str::from_utf8(slice).unwrap_or_else(|error| std::str::from_utf8(&slice[..error.valid_up_to()]).unwrap());
                if !run.is_empty() {
                    for point in run.chars().map(u32::from).filter(|point| point & !0x9F != 0) {
                        h.print(point);
                    }
                    i += run.len();
                    continue;
                }
            }
            if self.state == State::CsiParam {
                // Parameters, the bulk of a sequence, without the table.
                while i < bytes.len() && (b'0'..=b';').contains(&bytes[i]) {
                    self.param(bytes[i]);
                    i += 1;
                }
                if i == bytes.len() {
                    break;
                }
            }
            if self.state == State::Osc {
                // An OSC string's text (control bytes end it or are dropped: the table), taken at once.
                let end = i + crate::vector::text(&bytes[i..]);
                self.collect(&bytes[i..end], self.osc_limit(&bytes[i..end]));
                i = end;
                if i == bytes.len() {
                    break;
                }
            }
            if self.state == State::String {
                // Its bytes (C0 controls too) up to one that ends it (CAN, SUB, ESC) or a C1 control, at once.
                let end = i + crate::vector::string(&bytes[i..]);
                h.apc(&bytes[i..end]);
                i = end;
                if i == bytes.len() {
                    break;
                }
            }
            if self.state == State::DcsPassthrough {
                // Its bytes up to one that ends it, DEL dropped (Ghostty's table ignores it there).
                let end = bytes[i..].iter().position(|byte| matches!(byte, 0x18 | 0x1A | 0x1B | 0x7F)).map_or(bytes.len(), |end| i + end);
                self.collect(&bytes[i..end], if self.inter == u32::from(b'+') << 8 | u32::from(b'q') { XTGETTCAP } else { DCS });
                i = end;
                if bytes.get(i) == Some(&0x7F) {
                    i += 1;
                    continue;
                }
                if i == bytes.len() {
                    break;
                }
            }
            let byte = bytes[i];
            i += 1;
            if self.state == State::Ground {
                let (first, second) = self.utf8.next(byte);
                for point in [first, second].into_iter().flatten() {
                    self.codepoint(point, h);
                }
            } else {
                self.step(byte, h);
            }
        }
    }

    /// A whole CSI sequence at the start of `bytes` (ESC [, a private marker, parameters, intermediates, the final byte)
    /// taken at once, as the table would take it byte by byte; the bytes taken, or 0 for anything else (a control or a
    /// byte the table ignores inside, the input ending first).
    fn csi(&mut self, bytes: &[u8], h: &mut impl Handler) -> usize {
        let span = |from: usize, range: std::ops::RangeInclusive<u8>| from + bytes[from..].iter().take_while(|byte| range.contains(byte)).count();
        if bytes.get(1) != Some(&b'[') || bytes.get(2) == Some(&b':') {
            return 0;
        }
        let marker = span(2, 0x3C..=0x3F).min(3);
        let params = span(marker, 0x30..=0x3B);
        let last = span(params, 0x20..=0x2F);
        if !bytes.get(last).is_some_and(|byte| (0x40..=0x7E).contains(byte)) {
            return 0;
        }
        self.enter(State::CsiEntry);
        for byte in &bytes[2..marker] {
            self.intermediate(*byte);
        }
        // Parameters as `param` takes them, in locals.
        let (mut count, mut acc, mut digits, mut colons) = (0, 0u16, false, 0u32);
        for byte in &bytes[marker..params] {
            if *byte <= b'9' {
                (acc, digits) = (acc.saturating_mul(10).saturating_add(u16::from(*byte - b'0')), true);
            } else if count < PARAMS {
                self.params[count] = acc;
                colons |= u32::from(*byte == b':') << count;
                (count, acc, digits) = (count + 1, 0, false);
            }
        }
        (self.count, self.acc, self.digits, self.colons) = (count, acc, digits, colons);
        for byte in &bytes[params..last] {
            self.intermediate(*byte);
        }
        self.state = State::Ground;
        let (colons, inter, byte) = (self.colons, self.inter, bytes[last]);
        // Colons only for SGR (stream.zig): any other sequence with one is dropped.
        if let Some(params) = self.finish().filter(|_| byte == b'm' || colons == 0) {
            h.csi(params, colons, inter, byte);
        }
        last + 1
    }

    /// stream.zig handleCodepoint: C0 executes, ESC starts a sequence, C1 code points are ignored, the rest prints.
    fn codepoint(&mut self, point: u32, h: &mut impl Handler) {
        if point & !0x9F != 0 {
            h.print(point);
        } else if point == 0x1B {
            self.enter(State::Escape);
        } else if point < 0x20 {
            h.execute(point as u8);
        }
    }

    #[inline]
    fn param(&mut self, byte: u8) {
        if byte <= b'9' {
            if self.count < PARAMS {
                self.acc = self.acc.saturating_mul(10).saturating_add(u16::from(byte - b'0'));
                self.digits = true;
            }
        } else if self.count < PARAMS {
            self.params[self.count] = self.acc;
            self.colons |= u32::from(byte == b':') << self.count;
            (self.count, self.acc, self.digits) = (self.count + 1, 0, false);
        }
    }

    #[inline]
    fn intermediate(&mut self, byte: u8) {
        if self.inters < 4 {
            (self.inter, self.inters) = (self.inter << 8 | u32::from(byte), self.inters + 1);
        }
    }

    fn collect(&mut self, bytes: &[u8], limit: usize) {
        if self.data.len() + bytes.len() > limit {
            self.dropped = true;
        } else if !self.dropped {
            self.data.extend_from_slice(bytes);
        }
    }

    /// The parameters with the one being read.
    fn finish(&mut self) -> Option<&[u16]> {
        if self.count >= PARAMS {
            return None;
        }
        if self.digits {
            (self.params[self.count], self.count) = (self.acc, self.count + 1);
        }
        Some(&self.params[..self.count])
    }

    fn enter(&mut self, state: State) {
        if matches!(state, State::Escape | State::CsiEntry | State::DcsEntry) {
            (self.inter, self.inters, self.count, self.colons, self.acc, self.digits) = (0, 0, 0, 0, 0, false);
        }
        if matches!(state, State::Osc | State::DcsEntry | State::String) {
            self.data.clear();
            self.dropped = false;
        }
        self.state = state;
    }

    /// Leaving a string: it is handed over (an OSC not when CAN or SUB cut it: upstream Ghostty cancels it). A buffer
    /// grown past what common strings need (a clipboard's megabytes) goes with it.
    fn leave(&mut self, byte: u8, h: &mut impl Handler) {
        match self.state {
            State::Osc if !self.dropped && self.osc_fits() && !matches!(byte, 0x18 | 0x1A) => h.osc(&self.data, byte == 0x07),
            State::String => h.apc_end(),
            State::DcsPassthrough if !self.dropped => {
                let (inter, last) = (self.inter >> 8, self.inter as u8);
                if let Some(params) = self.finish().map(<[u16]>::to_vec) {
                    h.dcs(&params, inter, last, &self.data);
                }
            }
            _ => {}
        }
        if self.data.capacity() > DCS {
            self.data = Vec::new();
        }
    }

    /// How long the OSC string may grow with `more`: its number, `;` and Ghostty's limit for what follows (8 MiB for the
    /// commands it reads into a growing buffer: clipboards, drag and drop, program status).
    fn osc_limit(&self, more: &[u8]) -> usize {
        let (mut number, mut length) = ([0u8; 5], 0);
        for byte in self.data.iter().chain(more).take(5).take_while(|byte| **byte != b';') {
            (number[length], length) = (*byte, length + 1);
        }
        let large = [&b"52"[..], b"72", b"5522", b"7501"].contains(&&number[..length]);
        length + 1 + if large { CLIPBOARD } else { OSC }
    }

    fn osc_fits(&self) -> bool {
        self.data.len() <= self.osc_limit(&[])
    }

    /// One byte outside ground state (Ghostty's table: "anywhere" rules, then the state's own).
    fn step(&mut self, byte: u8, h: &mut impl Handler) {
        use State::*;
        let state = self.state;
        let anywhere = match byte {
            0x18 | 0x1A => Some((Ground, true)),
            0x80..=0x8F | 0x91..=0x97 | 0x99 | 0x9A => Some((Ground, true)),
            0x9C => Some((Ground, false)),
            0x1B => Some((Escape, false)),
            0x98 | 0x9E | 0x9F => Some((String, false)),
            0x9B => Some((CsiEntry, false)),
            0x90 => Some((DcsEntry, false)),
            0x9D => Some((Osc, false)),
            _ => None,
        };
        // The states whose own rules take these bytes first.
        let own = match (state, byte) {
            (Osc, 0x80..=0xFF) | (DcsIgnore, 0x80..=0xFF) => true,
            (CsiParam, 0x18 | 0x1A) => {
                self.state = Ground;
                return;
            }
            _ => false,
        };
        if let (Some((next, execute)), false) = (anywhere, own) {
            // Exit and entry actions run only when the state changes (ESC ESC keeps what the first one cleared).
            if next != state {
                self.leave(byte, h);
            }
            if execute {
                self.execute(byte, h);
            }
            if next != state {
                self.enter(next);
                if next == String {
                    h.apc_start();
                }
            }
            return;
        }
        let c0 = byte < 0x20;
        match state {
            Ground => unreachable!("ground bytes go through the decoder"),
            Escape | EscapeIntermediate if c0 => h.execute(byte),
            Escape if byte == b'[' => self.enter(CsiEntry),
            Escape if byte == b']' => self.enter(Osc),
            Escape if byte == b'P' => self.enter(DcsEntry),
            Escape if matches!(byte, b'X' | b'^' | b'_') => {
                self.enter(String);
                h.apc_start();
            }
            Escape | EscapeIntermediate if (0x20..=0x2F).contains(&byte) => {
                self.intermediate(byte);
                self.state = EscapeIntermediate;
            }
            Escape | EscapeIntermediate if (0x30..=0x7E).contains(&byte) => {
                self.state = Ground;
                h.esc(self.inter, byte);
            }
            Escape | EscapeIntermediate => {}
            CsiParam if byte <= 0x0F => h.execute(byte),
            CsiParam if c0 || byte == 0x7F => {}
            CsiEntry | CsiIntermediate | CsiIgnore if c0 => h.execute(byte),
            CsiEntry | CsiParam if (0x30..=0x3B).contains(&byte) && byte != b':' || state == CsiParam && byte == b':' => {
                self.state = CsiParam;
                self.param(byte);
            }
            CsiEntry if byte == b':' => self.state = CsiIgnore,
            CsiEntry if (0x3C..=0x3F).contains(&byte) => {
                self.intermediate(byte);
                self.state = CsiParam;
            }
            CsiParam if (0x3C..=0x3F).contains(&byte) => self.state = CsiIgnore,
            CsiEntry | CsiParam | CsiIntermediate if (0x20..=0x2F).contains(&byte) => {
                self.intermediate(byte);
                self.state = CsiIntermediate;
            }
            CsiIntermediate if (0x30..=0x3F).contains(&byte) => self.state = CsiIgnore,
            CsiEntry | CsiParam | CsiIntermediate if (0x40..=0x7E).contains(&byte) => {
                self.state = Ground;
                let (colons, inter) = (self.colons, self.inter);
                // Colons only for SGR (stream.zig): any other sequence with one is dropped.
                if let Some(params) = self.finish().filter(|_| byte == b'm' || colons == 0) {
                    h.csi(params, colons, inter, byte);
                }
            }
            CsiIgnore if (0x40..=0x7E).contains(&byte) => self.state = Ground,
            CsiEntry | CsiParam | CsiIntermediate | CsiIgnore => {}
            DcsEntry | DcsParam | DcsIntermediate if c0 || byte == 0x7F => {}
            DcsEntry | DcsParam if (0x30..=0x39).contains(&byte) || byte == b';' => {
                self.state = DcsParam;
                self.param(byte);
            }
            DcsEntry if (0x3C..=0x3F).contains(&byte) => {
                self.intermediate(byte);
                self.state = DcsParam;
            }
            DcsEntry | DcsParam if byte == b':' || state == DcsParam && (0x3C..=0x3F).contains(&byte) => self.state = DcsIgnore,
            DcsEntry | DcsParam | DcsIntermediate if (0x20..=0x2F).contains(&byte) => {
                self.intermediate(byte);
                self.state = DcsIntermediate;
            }
            DcsIntermediate if (0x30..=0x3F).contains(&byte) => self.state = DcsIgnore,
            DcsEntry | DcsParam | DcsIntermediate if (0x40..=0x7E).contains(&byte) => {
                self.intermediate(byte);
                self.state = DcsPassthrough;
            }
            DcsEntry | DcsParam | DcsIntermediate | DcsIgnore | DcsPassthrough => {}
            Osc if byte == 0x07 => {
                self.leave(byte, h);
                self.state = Ground;
            }
            Osc if byte >= 0x20 => self.collect(&[byte], self.osc_limit(&[byte])),
            Osc | String => {}
        }
    }

    /// C0 and C1 controls: C1 bytes act as their ESC equivalents.
    fn execute(&mut self, byte: u8, h: &mut impl Handler) {
        if byte > 0x7F {
            h.esc(0, byte - 0x40);
        } else {
            h.execute(byte);
        }
    }
}

/// UTF-8 with Unicode's maximal subpart replacement (Ghostty's decoder): one U+FFFD per invalid subpart, and the byte
/// that broke a sequence decoded again.
#[derive(Clone, Default)]
struct Decoder {
    pending: u8,
    value: u32,
    low: u8,
    high: u8,
}

impl Decoder {
    fn next(&mut self, byte: u8) -> (Option<u32>, Option<u32>) {
        if self.pending == 0 {
            return (self.start(byte), None);
        }
        if byte < self.low || byte > self.high {
            self.pending = 0;
            return (Some(0xFFFD), self.start(byte));
        }
        (self.value, self.pending, self.low, self.high) = (self.value << 6 | u32::from(byte & 0x3F), self.pending - 1, 0x80, 0xBF);
        (if self.pending == 0 { Some(self.value) } else { None }, None)
    }

    fn start(&mut self, byte: u8) -> Option<u32> {
        (self.low, self.high) = (0x80, 0xBF);
        (self.pending, self.value) = match byte {
            0..=0x7F => return Some(u32::from(byte)),
            0xC2..=0xDF => (1, u32::from(byte & 0x1F)),
            0xE0..=0xEF => (2, u32::from(byte & 0x0F)),
            0xF0..=0xF4 => (3, u32::from(byte & 0x07)),
            _ => return Some(0xFFFD),
        };
        match byte {
            0xE0 => self.low = 0xA0,
            0xED => self.high = 0x9F,
            0xF0 => self.low = 0x90,
            0xF4 => self.high = 0x8F,
            _ => {}
        }
        None
    }
}
