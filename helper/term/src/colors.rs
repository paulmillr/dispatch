//! Colors programs set and ask for (Ghostty's osc/parsers/color.zig and kitty_color.zig, color.zig's RGB.parse, the
//! stream handler's colorOperation and kittyColorOperation): the palette (OSC 4, 104), the default foreground,
//! background and cursor (OSC 10 to 12, 110 to 112), the same through kitty's color protocol (OSC 21). The other xterm
//! colors (OSC 5, 105, 13 to 19, 113 to 119) and kitty's other keys are read and kept nowhere, as in Ghostty.

use crate::term::Term;

type Rgb = (u8, u8, u8);

/// A color spec as Ghostty's RGB.parse reads it (spaces and tabs around it dropped): `#` and 3, 6, 9 or 12 hex
/// digits, an X11 color name in any case (`src/x11.txt`), 3 or 6 bare hex digits, `rgb:R/G/B` (1 to 4 hex digits each)
/// or `rgbi:R/G/B` (intensities from 0 to 1).
pub(crate) fn color(spec: &[u8]) -> Option<Rgb> {
    let spec = std::str::from_utf8(spec).ok()?.trim_matches([' ', '\t']);
    let hex = |part: &str| {
        let value = u32::from_str_radix(part, 16).ok().filter(|_| (1..=4).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
        Some((value * 255 / ((1 << (4 * part.len())) - 1)) as u8)
    };
    let split = |text: &str, n: usize| Some((hex(text.get(..n)?)?, hex(text.get(n..2 * n)?)?, hex(text.get(2 * n..)?)?));
    if let Some(digits) = spec.strip_prefix('#') {
        return [3, 6, 9, 12].contains(&digits.len()).then(|| split(digits, digits.len() / 3)).flatten();
    }
    if let Some(found) = include_str!("x11.txt").lines().find_map(|line| {
        let mut words = line.splitn(4, ' ');
        let rgb = [words.next()?, words.next()?, words.next()?];
        words.next().filter(|name| name.eq_ignore_ascii_case(spec)).map(|_| rgb.map(|value| value.parse::<u8>().unwrap()))
    }) {
        return Some((found[0], found[1], found[2]));
    }
    if matches!(spec.len(), 3 | 6) {
        return split(spec, spec.len() / 3);
    }
    let (intensity, parts) = match spec.strip_prefix("rgbi:") {
        Some(parts) => (true, parts),
        None => (false, spec.strip_prefix("rgb:").filter(|_| spec.len() >= 9)?),
    };
    // fraction.zig: a sign, digits, a dot and digits; the value from 0 to 1, times 255 (truncated, as Ghostty's float).
    let fraction = |part: &str| -> Option<u8> {
        let precision = 15;
        let (negative, text) = match part.as_bytes().first() {
            Some(b'-') => (true, &part[1..]),
            Some(b'+') => (false, &part[1..]),
            _ => (false, part),
        };
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
        (digits(whole) && digits(fraction) && whole.len() + fraction.len() > 0).then_some(())?;
        let magnitude = whole.bytes().fold(0f64, |value, digit| value * 10.0 + f64::from(digit - b'0'))
            + fraction.bytes().take(precision).fold(0u64, |value, digit| value * 10 + u64::from(digit - b'0')) as f64 / 10u64.pow(fraction.len().min(precision) as u32) as f64;
        let value = if negative { -magnitude } else { magnitude };
        (0.0..=1.0).contains(&value).then(|| (value * 255.0) as u8)
    };
    let mut parts = parts.splitn(3, '/');
    let mut next = || parts.next().and_then(|part| if intensity { fraction(part) } else { hex(part) });
    Some((next()?, next()?, next()?))
}

/// `rgb:RRRR/GGGG/BBBB` (xterm's replies) or `rgb:RR/GG/BB` (kitty's).
fn hex((r, g, b): Rgb, wide: bool) -> String {
    if wide {
        format!("rgb:{:04x}/{:04x}/{:04x}", u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257)
    } else {
        format!("rgb:{r:02x}/{g:02x}/{b:02x}")
    }
}

/// A palette index or another number, as Ghostty's lib.parseInt reads it.
fn index(text: &[u8]) -> Option<u16> {
    crate::prompt::number(text, false)
}

impl Term {
    /// Palette entry `index` as a program set it, else the viewer's (none when not known).
    fn entry(&self, index: u8) -> Option<Rgb> {
        let set = self.meta.palette.iter().find(|(each, _)| *each == index).map(|(_, rgb)| *rgb);
        set.or(self.config.colors.as_ref().map(|colors| colors.palette[usize::from(index)]))
    }

    /// The default foreground (0), background (1) or cursor (2) as a program set it, else the viewer's.
    fn dynamic(&self, slot: usize) -> Option<Rgb> {
        let known = self.config.colors.as_ref();
        [self.meta.foreground, self.meta.background, self.meta.cursor][slot]
            .or(known.and_then(|colors| [Some(colors.foreground), Some(colors.background), colors.cursor][slot]))
    }

    fn set_dynamic(&mut self, slot: usize, rgb: Option<Rgb>) {
        *[&mut self.meta.foreground, &mut self.meta.background, &mut self.meta.cursor][slot] = rgb;
    }

    fn set_entry(&mut self, index: u8, rgb: Option<Rgb>) {
        self.meta.palette.retain(|(each, _)| *each != index);
        self.meta.palette.extend(rgb.map(|rgb| (index, rgb)));
        self.meta.palette.sort();
    }

    /// OSC 4, 5, 10 to 19, 104, 105, 110 to 119 (`number`): set, query, reset; replies end as the request did (`bell`).
    pub(crate) fn colors(&mut self, number: &[u8], payload: &[u8], bell: bool) {
        let Some(number) = index(number) else { return };
        let mut parts = payload.split(|byte| *byte == b';').filter(|part| !part.is_empty());
        let (mut reply, end) = (String::new(), if bell { "\x07" } else { "\x1b\\" });
        let extended = self.config.answers.extended;
        let before = self.meta.clone();
        match number {
            4 | 5 => {
                // Pairs of index (OSC 5's and OSC 4's past 255: the special colors, kept nowhere) and spec.
                while let (Some(at), Some(spec)) = (parts.next(), parts.next()) {
                    let Some(at) = index(at).filter(|at| *at < if number == 4 { 261 } else { 5 }) else { break };
                    let palette = u8::try_from(at).ok().filter(|_| number == 4);
                    if spec == b"?" {
                        reply += &palette.and_then(|at| Some(format!("\x1b]4;{at};{}{end}", hex(self.entry(at)?, true)))).filter(|_| extended).unwrap_or_default();
                    } else if let Some(rgb) = color(spec) {
                        palette.into_iter().for_each(|at| self.set_entry(at, Some(rgb)));
                    } else {
                        break;
                    }
                }
            }
            104 => {
                // Each index (special colors past 255 kept nowhere, others skipped), or with none the whole palette.
                let indexes: Vec<u16> = parts.filter_map(index).filter(|at| *at < 261).collect();
                self.meta.palette.retain(|(at, _)| !indexes.is_empty() && !indexes.contains(&u16::from(*at)));
            }
            10..=19 => {
                // Each spec the next color from `number` on (13 to 19 kept nowhere).
                for (slot, spec) in (usize::from(number) - 10..10).zip(parts) {
                    if spec == b"?" {
                        let value = if slot < 3 { self.dynamic(slot).or(if slot == 2 { self.dynamic(0) } else { None }) } else { None };
                        reply += &value.filter(|_| extended).map_or(String::new(), |rgb| format!("\x1b]{};{}{end}", slot + 10, hex(rgb, true)));
                    } else if let Some(rgb) = color(spec) {
                        if slot < 3 {
                            self.set_dynamic(slot, Some(rgb));
                        }
                    } else {
                        break;
                    }
                }
            }
            110..=112 if parts.next().is_none() => self.set_dynamic(usize::from(number) - 110, None),
            _ => {}
        }
        if self.meta != before {
            self.meta_version = self.next();
        }
        self.respond(&reply);
    }

    /// OSC 21, kitty's color protocol: `key=value` by `;` (a key: a palette index, or `foreground`, `background`,
    /// `cursor`, and kitty's other special colors, which are kept nowhere), a value: a spec sets, `?` asks, nothing
    /// resets. One reply for the asked ones (`key=rgb:rr/gg/bb`, `key=` for one of Ghostty's not set).
    pub(crate) fn kitty_colors(&mut self, payload: &[u8], bell: bool) {
        const SPECIAL: [&[u8]; 8] = [b"foreground", b"background", b"selection_foreground", b"selection_background", b"cursor", b"cursor_text", b"visual_bell",
            b"second_transparent_background"];
        let mut items = Vec::new();
        for field in payload.split(|byte| *byte == b';') {
            if items.len() >= (256 + SPECIAL.len()) * 2 {
                return;
            }
            let (key, value) = field.iter().position(|byte| *byte == b'=').map_or((field, &[][..]), |at| (&field[..at], &field[at + 1..]));
            // A palette entry (0..256) or a special color (256 + its place).
            let Some(key) = SPECIAL.iter().position(|name| *name == key).map(|at| 256 + at).or_else(|| index(key).filter(|at| *at < 256).map(usize::from)) else { continue };
            let value = std::str::from_utf8(value).map_or(value, |text| text.trim_matches(' ').as_bytes());
            if value.is_empty() || value == b"?" || color(value).is_some() {
                items.push((key, value));
            }
        }
        let before = self.meta.clone();
        let mut reply = String::new();
        for (key, value) in items {
            // Ghostty keeps the palette, foreground (256), background (257) and cursor (260).
            let slot = [256, 257, 260].iter().position(|each| *each == key);
            let name = SPECIAL.get(key.wrapping_sub(256)).map_or(key.to_string(), |name| String::from_utf8_lossy(name).into_owned());
            match value {
                b"?" if key < 256 || slot.is_some() => {
                    let rgb = if key < 256 { self.entry(key as u8) } else { self.dynamic(slot.unwrap()) };
                    reply += &format!(";{name}={}", rgb.map_or(String::new(), |rgb| hex(rgb, false)));
                }
                b"?" => {}
                _ => {
                    let rgb = color(value);
                    match slot {
                        _ if key < 256 => self.set_entry(key as u8, rgb),
                        Some(slot) => self.set_dynamic(slot, rgb),
                        None => {}
                    }
                }
            }
        }
        if self.meta != before {
            self.meta_version = self.next();
        }
        if !reply.is_empty() && self.config.answers.extended && self.config.colors.is_some() {
            self.respond(&format!("\x1b]21{reply}{}", if bell { "\x07" } else { "\x1b\\" }));
        }
    }
}
