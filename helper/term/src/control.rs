//! What each control, escape and control sequence does (Ghostty's stream.zig mapping and stream handler, the Swift
//! port's Sequences.swift and StreamHandler.swift): modes, the pen (SGR), kitty keyboard flags, replies to the program.

use crate::cell::{Color, Underline, flag};
use crate::input::{MouseEvents, MouseFormat};
use crate::parse::Handler;
use crate::sync::Shape;
use crate::term::{MODES, Protection, Term, mode};

impl Term {
    fn mode(&mut self, value: u16, ansi: bool, on: bool) {
        let Some(mode) = crate::term::find(value, ansi) else { return };
        self.set(mode, on);
        match (value, ansi) {
            (6, false) => self.goto(1, 1),
            (47 | 1047 | 1049, false) => self.switch(value, on),
            (1048, false) if on => self.save_cursor(),
            (1048, false) => self.restore_cursor(),
            (9 | 1000 | 1002 | 1003, false) => {
                self.mouse = if !on { MouseEvents::None } else { [MouseEvents::X10, MouseEvents::Normal, MouseEvents::Button, MouseEvents::Any][[9, 1000, 1002, 1003].iter().position(|each| *each == value).unwrap()] };
            }
            (1005 | 1006 | 1015 | 1016, false) => {
                self.mouse_format = if !on { MouseFormat::X10 } else { [MouseFormat::Utf8, MouseFormat::Sgr, MouseFormat::Urxvt, MouseFormat::SgrPixels][[1005, 1006, 1015, 1016].iter().position(|each| *each == value).unwrap()] };
            }
            (2048, false) if on && self.config.answers.extended => self.size_report(48),
            (2033, false) if on && self.config.answers.extended => self.visibility(),
            (69, false) if !on => (self.left, self.right) = (0, self.cols - 1),
            // DECCOLM: only with mode 40: 132 or 80 columns, cleared, the cursor home (Ghostty's deccolm).
            (3, false) if !self.get(crate::term::find(40, false).unwrap()) => self.set(mode, false),
            (3, false) => {
                let cols = if on { 132 } else { 80 };
                if cols * self.rows > crate::MAX_CELLS {
                    self.set(mode, self.cols == 132);
                    return;
                }
                self.deccolm(cols);
                self.erase_display(2, false);
                self.goto(1, 1);
            }
            _ => {}
        }
    }

    /// The visibility report (DSR 998, mode 2033).
    pub(crate) fn visibility(&mut self) {
        self.respond(if self.config.visible { "\x1b[?999;1n" } else { "\x1b[?999;2n" });
    }

    /// DECRPM's state of a mode (Ghostty's modes.getReport): 1 set, 2 reset, 4 permanently reset (DECECM, 117, and the
    /// ANSI modes xterm lists as fixed), 0 not one.
    fn report(&self, value: u16, ansi: bool) -> u16 {
        match crate::term::find(value, ansi) {
            _ if !ansi && value == 117 || ansi && matches!(value, 1 | 5 | 7 | 10 | 11 | 13..=19) => 4,
            Some(index) => 2 - (self.modes >> index & 1) as u16,
            None => 0,
        }
    }



    /// A size report: 48 (mode 2048: rows, cols, pixels), 4 (pixels), 6 (cell), 8 (cells), 9 (the screen in cells).
    pub(crate) fn size_report(&mut self, kind: u16) {
        let (rows, cols, (width, height)) = (self.rows, self.cols, (usize::from(self.config.cell.0), usize::from(self.config.cell.1)));
        let text = match kind {
            48 => format!("\x1b[48;{rows};{cols};{};{}t", rows * height, cols * width),
            4 => format!("\x1b[4;{};{}t", rows * height, cols * width),
            6 => format!("\x1b[6;{height};{width}t"),
            _ => format!("\x1b[{kind};{rows};{cols}t"),
        };
        self.respond(&text);
    }

    /// Sets the pen from SGR parameters (Ghostty's sgr.zig): colons group a parameter's parts (4:3, 38:2::r:g:b).
    fn sgr(&mut self, params: &[u16], colons: u32) {
        let style = &mut self.cursor.pen.style;
        let colon = |index: usize| index < 32 && colons >> index & 1 != 0;
        // A reset keeps what is not drawn (protection, semantic content).
        let reset = |style: &mut crate::cell::Style| *style = crate::cell::Style { flags: style.flags & !flag::DRAWN, ..Default::default() };
        if params.is_empty() {
            reset(style);
        }
        let mut i = 0;
        while i < params.len() {
            let (start, rest) = (i, params.len() - i);
            let joined = colon(i);
            i += 1;
            // Parts of this parameter (after colons).
            let mut parts = 0;
            while colon(start + parts) && start + parts + 1 < params.len() {
                parts += 1;
            }
            if joined && !matches!(params[start], 4 | 38 | 48 | 58) {
                i = start + parts + 1;
                continue;
            }
            let p = |k: usize| params[start + k];
            match p(0) {
                0 => reset(style),
                1 => style.flags |= flag::BOLD,
                2 => style.flags |= flag::FAINT,
                3 => style.flags |= flag::ITALIC,
                4 if !joined => style.set_underline(Underline::Single),
                4 => {
                    i = start + parts + 1;
                    if parts == 1 {
                        style.set_underline([Underline::None, Underline::Single, Underline::Double, Underline::Curly, Underline::Dotted, Underline::Dashed].get(usize::from(p(1))).copied().unwrap_or(Underline::Single));
                    }
                }
                5 | 6 => style.flags |= flag::BLINK,
                7 => style.flags |= flag::INVERSE,
                8 => style.flags |= flag::INVISIBLE,
                9 => style.flags |= flag::STRIKE,
                21 => style.set_underline(Underline::Double),
                22 => style.flags &= !(flag::BOLD | flag::FAINT),
                23 => style.flags &= !flag::ITALIC,
                24 => style.set_underline(Underline::None),
                25 => style.flags &= !flag::BLINK,
                27 => style.flags &= !flag::INVERSE,
                28 => style.flags &= !flag::INVISIBLE,
                29 => style.flags &= !flag::STRIKE,
                30..=37 => style.fg = Color::Index((p(0) - 30) as u8),
                39 => style.fg = Color::Default,
                40..=47 => style.bg = Color::Index((p(0) - 40) as u8),
                49 => style.bg = Color::Default,
                53 => style.flags |= flag::OVERLINE,
                55 => style.flags &= !flag::OVERLINE,
                59 => style.underline_color = Color::Default,
                90..=97 => style.fg = Color::Index((p(0) - 82) as u8),
                100..=107 => style.bg = Color::Index((p(0) - 92) as u8),
                38 | 48 | 58 if rest >= 2 => {
                    if joined { i = start + parts + 1; }
                    let color = if p(1) == 5 && rest >= 3 {
                        i = start + 3;
                        Some(Color::Index(p(2) as u8))
                    } else if p(1) == 2 && rest >= 5 {
                        // 38;2;r;g;b, or with colons 38:2:r:g:b and 38:2:space:r:g:b.
                        // `parts` counts the colon after 38 as well; Ghostty's countColon here starts at the 2.
                        match if joined { [(4, 2), (5, 3)].iter().find(|(n, _)| *n == parts).map(|(_, at)| *at) } else { Some(2) } {
                            Some(at) => {
                                i = start + at + 3;
                                Some(Color::Rgb(p(at) as u8, p(at + 1) as u8, p(at + 2) as u8))
                            }
                            None => {
                                i = start + parts + 1;
                                None
                            }
                        }
                    } else {
                        None
                    };
                    match (p(0), color) {
                        (38, Some(color)) => style.fg = color,
                        (48, Some(color)) => style.bg = color,
                        (_, Some(color)) => style.underline_color = color,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn kitty(&mut self, last: u8, params: &[u16]) {
        let (stack, index) = &mut self.buffers[usize::from(self.alt)].kitty;
        let (first, single) = (params.first().copied(), params.len() == 1);
        match last {
            b'>' if !single || first.unwrap_or(0) <= 31 => {
                *index = (*index + 1) & 7;
                stack[*index] = if single { first.unwrap_or(0) as u8 } else { 0 };
            }
            b'<' => {
                let n = if single { usize::from(first.unwrap_or(1)) } else { 1 };
                if n >= 8 {
                    (*stack, *index) = ([0; 8], 0);
                }
                for _ in 0..n.min(8) {
                    stack[*index] = 0;
                    *index = (*index + 7) & 7;
                }
            }
            b'=' if first.unwrap_or(0) <= 31 => {
                let flags = first.unwrap_or(0) as u8;
                match params.get(1).copied().unwrap_or(1) {
                    1 => stack[*index] = flags,
                    2 => stack[*index] |= flags,
                    3 => stack[*index] &= !flags,
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Handler for Term {
    fn ascii(&mut self, run: &[u8]) {
        self.print_ascii(run);
    }

    fn print(&mut self, point: u32) {
        self.print_char(point);
    }

    // Each control, escape, CSI and OSC sequence goes to the notes first (notes.rs: the same reading as a Scanner's).
    fn execute(&mut self, byte: u8) {
        self.notes.execute(byte);
        match byte {
            0x05 => {
                let answer = self.config.answerback.clone();
                self.reply.extend(answer);
            }
            0x08 if self.cursor.over > 0 => {
                self.cursor.over -= 1;
                self.cursor.pending = self.cursor.over > 0;
            }
            0x08 => self.left(1),
            0x09 => self.tab(1),
            0x0A..=0x0C => {
                self.index();
                if self.get(mode::LINEFEED) {
                    self.carriage_return();
                }
            }
            0x0D => self.carriage_return(),
            0x0E => self.charsets.gl = 1,
            0x0F => self.charsets.gl = 0,
            _ => {}
        }
    }

    fn esc(&mut self, inter: u32, last: u8) {
        self.notes.esc(inter, last);
        let slot = match inter {
            0x28..=0x2B => Some((inter - 0x28) as usize),
            _ => None,
        };
        let set = match last {
            b'B' => Some(0),
            b'0' => Some(1),
            b'A' => Some(2),
            _ => None,
        };
        if let Some(set) = set {
            if let Some(slot) = slot {
                self.charsets.sets[slot] = set;
            }
            return;
        }
        match (inter, last) {
            (0, b'7') => self.save_cursor(),
            (0, b'8') => self.restore_cursor(),
            (0, b'D') => self.index(),
            (0, b'E') => {
                self.index();
                self.carriage_return();
            }
            (0, b'H') => self.tabs[self.cursor.x] = true,
            (0, b'M') => self.reverse_index(),
            (0, b'N') => self.charsets.single = Some(2),
            (0, b'O') => self.charsets.single = Some(3),
            (0, b'n') => self.charsets.gl = 2,
            (0, b'o') => self.charsets.gl = 3,
            (0, b'Z') if self.config.answers.extended => self.respond(self.config.answers.primary),
            (0, b'c') => self.reset(),
            (0x23, b'8') => self.decaln(),
            (0, b'V') => self.protect(Protection::Iso),
            (0, b'W') => self.protect(Protection::Off),
            (0, b'=') => self.set(mode::KEYPAD, true),
            (0, b'>') => self.set(mode::KEYPAD, false),
            _ => {}
        }
    }

    fn csi(&mut self, params: &[u16], colons: u32, inter: u32, last: u8) {
        self.notes.csi(params, colons, inter, last);
        let (n, extended) = (params.len(), self.config.answers.extended);
        let (p0, p1) = (params.first().copied().unwrap_or(0), params.get(1).copied().unwrap_or(0));
        // One parameter at most (0 means 1); more: the sequence does nothing.
        let one = |default: u16| match n {
            0 => Some(default),
            1 => Some(p0),
            _ => None,
        };
        let count = || match n {
            0 => Some(1usize),
            1 => Some(usize::from(p0)),
            _ => None,
        };
        match (inter, last) {
            (0, b'A' | b'k') => one(1).map_or((), |m| self.up(usize::from(m))),
            (0, b'B') => one(1).map_or((), |m| self.down(usize::from(m))),
            (0, b'C') => one(1).map_or((), |m| self.right(usize::from(m))),
            (0, b'D' | b'j') => one(1).map_or((), |m| self.left(usize::from(m))),
            (0, b'E') => one(1).map_or((), |m| {
                self.down(usize::from(m));
                self.carriage_return();
            }),
            (0, b'F') => one(1).map_or((), |m| {
                self.up(usize::from(m));
                self.carriage_return();
            }),
            // From the cursor as CUP takes it (from the scroll region's top left in origin mode).
            (0, b'G' | b'`') => one(1).map_or((), |m| self.goto(self.spot().0, m as isize)),
            (0, b'a') => one(1).map_or((), |m| self.goto(self.spot().0, self.spot().1 + m as isize)),
            (0, b'd') => one(1).map_or((), |m| self.goto(m as isize, self.spot().1)),
            (0, b'e') => one(1).map_or((), |m| self.goto(self.spot().0 + m as isize, self.spot().1)),
            (0, b'H' | b'f') if n <= 2 => self.goto(if n > 0 { p0 as isize } else { 1 }, if n > 1 { p1 as isize } else { 1 }),
            (0, b'I') => count().map_or((), |m| self.tab(m)),
            (0, b'Z') => count().map_or((), |m| self.tab_back(m)),
            // Placements stay where they are (Ghostty's insertLines/deleteLines leave pins alone).
            (0, b'L' | b'M') => count().map_or((), |m| self.pinned(|term| term.pins(), |term| term.shift_lines(m, last == b'L'))),
            (0, b'P') => count().map_or((), |m| self.delete_chars(m)),
            (0, b'S') => count().map_or((), |m| self.scroll_up(m)),
            (0, b'T') => count().map_or((), |m| self.scroll_down(m)),
            (0, b'X') => count().map_or((), |m| self.erase_chars(m)),
            (0, b'b') => count().map_or((), |m| self.repeat(m)),
            (0, b'@') if n <= 1 => self.insert_blanks(usize::from(if n == 0 { 1 } else { p0.max(1) })),
            (0 | 0x3F, b'J') if n <= 1 => self.erase_display(p0, inter == 0x3F),
            (0 | 0x3F, b'K') if n <= 1 => self.erase_line(p0, inter == 0x3F),
            (0x22, b'q') if n == 0 || n == 1 && p0 <= 2 => self.protect(if p0 == 1 { Protection::Dec } else { Protection::Off }),
            (0, b'g') if n == 1 && p0 == 3 => self.tabs.fill(false),
            (0, b'g') if n == 0 || p0 == 0 => self.tabs[self.cursor.x] = false,
            (0, b'W') if n == 0 || p0 == 0 => self.tabs[self.cursor.x] = true,
            (0, b'W') if p0 == 2 => self.tabs[self.cursor.x] = false,
            (0, b'W') if p0 == 5 => self.tabs.fill(false),
            (0x3F, b'W') if p0 == 5 => self.reset_tabs(),
            (0, b'c') => self.respond(self.config.answers.primary),
            (0x3E, b'c') => self.respond(self.config.answers.secondary),
            (0, b'h' | b'l') | (0x3F, b'h' | b'l') => {
                for value in params {
                    self.mode(*value, inter == 0, last == b'h');
                }
            }
            (0x3F, b's') => {
                for (index, (value, ansi, _)) in MODES.iter().enumerate() {
                    if params.contains(value) && !ansi {
                        self.saved_modes = self.saved_modes & !(1 << index) | self.modes & 1 << index;
                    }
                }
            }
            (0x3F, b'r') => {
                for (index, (value, ansi, _)) in MODES.iter().enumerate() {
                    if params.contains(value) && !ansi {
                        self.mode(*value, false, self.saved_modes >> index & 1 != 0);
                    }
                }
            }
            (0, b'm') => self.sgr(params, colons),
            (0x3E, b'm') if n == 0 || n <= 2 && matches!(p0, 0 | 1 | 2 | 4) => self.modify_other_keys = n == 2 && p0 == 4 && p1 == 2,
            (0x3E, b'n') => self.modify_other_keys = false,
            (0x3E, b's') if n == 0 || n == 1 && p0 <= 1 => self.shift = p0 == 1,
            (0, b'n') if n == 1 && p0 == 5 => self.respond("\x1b[0n"),
            (0, b'n') if n == 1 && p0 == 6 => self.respond(&format!("\x1b[{};{}R", self.spot().0, self.spot().1)),
            (0x3F, b'n') if extended && n == 1 && p0 == 6 => self.respond(&format!("\x1b[?{};{};1R", self.spot().0, self.spot().1)),
            (0x3F, b'n') if extended && n == 1 && p0 == 996 => self.respond(if self.config.dark { "\x1b[?997;1n" } else { "\x1b[?997;2n" }),
            (0x3F, b'n') if extended && n == 1 && p0 == 998 => self.visibility(),
            (0x24 | 0x3F24, b'p') if extended && n == 1 => {
                let (ansi, mark) = if inter == 0x24 { (true, "") } else { (false, "?") };
                let state = self.report(p0, ansi);
                self.respond(&format!("\x1b[{mark}{p0};{state}$y"));
            }
            (0x21, b'p') if n == 0 => self.soft_reset(),
            (0x24, b'}') if n == 1 && p0 <= 1 => self.aside = p0 == 1,
            (0x20, b'q') if n <= 1 && p0 <= 6 => {
                self.shape = [Shape::Block, Shape::Block, Shape::Block, Shape::Underline, Shape::Underline, Shape::Bar, Shape::Bar][usize::from(p0)];
                self.set(mode::BLINK, p0 == 0 || p0 % 2 == 1);
            }
            (0x3E, b'q') if extended => {
                let version = self.config.xtversion.clone();
                self.respond(&format!("\x1bP>|{version}\x1b\\"));
            }
            (0, b'r') if n <= 2 => self.region(p0, p1),
            (0, b's') if n == 0 && self.get(mode::MARGINS) => self.columns(0, 0),
            (0, b's') if n == 0 => self.save_cursor(),
            (0, b's') if n <= 2 => self.columns(p0, p1),
            (0, b't') if extended && n == 1 && p0 == 21 && self.config.title_report => self.respond(&format!("\x1b]l{}\x1b\\", crate::render::osc_text(&self.meta.title))),
            (0, b't') if extended && n == 1 && matches!(p0, 14 | 16 | 18 | 19) => self.size_report(p0 - 10),
            (0x23, b'y') if extended && n <= 1 && self.config.checksum.is_some() => self.checksum = p0 as u8 & 31,
            (0x2a, b'y') if extended && n <= 6 && self.config.checksum.is_some() => {
                // Ghostty's xt_checksum: DEC byte values and video attributes, or full codepoints; a wrapping u16 sum.
                let origin = self.get(mode::ORIGIN);
                let coord = |at: usize, default: usize, margin: usize, max: usize| {
                    let value = usize::from(params.get(at).copied().unwrap_or(0));
                    (if value == 0 { default } else { value }).saturating_add(margin).clamp(1, max) - 1
                };
                let (top, left) = (if origin { self.top } else { 0 }, if origin { self.left } else { 0 });
                let (top, bottom, left, right) = (coord(2, 1, top, self.rows), coord(4, self.rows, top, self.rows),
                    coord(3, 1, left, self.cols), coord(5, self.cols, left, self.cols));
                let on = |bit: u32| self.checksum >> bit & 1u8 != 0;
                let (mut sum, mut first) = (0u16, true);
                for y in top..=bottom {
                    let line = self.line(y);
                    for x in left..=right {
                        let cell = &line.cells[x];
                        let text = line.text(*cell);
                        let mut points = text.chars();
                        let point = points.next().map(u32::from);
                        let mut value = match (cell.wide, point) {
                            (crate::Wide::Tail, _) if on(4) => continue,
                            (crate::Wide::Tail, _) => 0x1b,
                            (_, None) if on(2) || on(3) => 0x20,
                            (_, None) => continue,
                            (_, Some(point)) if on(4) => point as u16,
                            (_, Some(0x7f | 0xff)) => 0,
                            (_, Some(point @ (0x20..=0x7e | 0x80..=0x9f | 0xa1..=0xfe))) => (point & 0x7f) as u16,
                            _ => 0x1b,
                        };
                        let style = &line.attr(*cell).style;
                        if !on(1) {
                            for (flag, add) in [(flag::PROTECTED, 4), (flag::INVISIBLE, 8), (flag::UNDERLINE, 16),
                                (flag::INVERSE, 32), (flag::BLINK, 64), (flag::BOLD, 128)] {
                                if style.flags & flag != 0 { value = value.wrapping_add(add); }
                            }
                        }
                        let extended = style.flags & (flag::FAINT | flag::ITALIC | flag::STRIKE) != 0 || style.underline() == Underline::Double;
                        if on(2) || first || value != 0x20 || extended { sum = sum.wrapping_add(value); }
                        if on(2) && !on(4) {
                            for point in points { sum = sum.wrapping_add(point as u16); }
                        }
                        first = false;
                    }
                    first = false;
                }
                if !on(0) { sum = 0u16.wrapping_sub(sum); }
                self.respond(&format!("\x1bP{p0}!~{sum:04X}\x1b\\"));
            }
            (0, b'u') => self.restore_cursor(),
            (0x3F, b'u') if extended => {
                let (stack, index) = self.buffers[usize::from(self.alt)].kitty;
                self.respond(&format!("\x1b[?{}u", stack[index]));
            }
            (0x3E | 0x3C | 0x3D, b'u') => self.kitty(inter as u8, params),
            _ => {}
        }
    }

    fn osc(&mut self, data: &[u8], bell: bool) {
        self.notes.osc(data, bell);
        self.reply.append(&mut self.notes.reply);
        self.command(data, bell);
    }

    fn apc_start(&mut self) {
        self.apc = (self.config.images > 0).then(Box::default);
    }

    fn apc(&mut self, data: &[u8]) {
        if self.apc.as_mut().is_some_and(|reader| !reader.feed(data)) {
            self.apc = None;
        }
    }

    fn apc_end(&mut self) {
        if let Some(command) = self.apc.take().and_then(|reader| reader.complete()) {
            self.place(command);
        }
    }

    fn dcs(&mut self, _params: &[u16], inter: u32, last: u8, data: &[u8]) {
        match (inter, last) {
            (0x24, b'q') => self.status_request(data),
            (0x2B, b'q') if self.config.answers.extended => self.capabilities(data),
            _ => {}
        }
    }
}
