//! Operating system commands and status requests (Ghostty's osc.zig parsers and stream handler, the Swift port's
//! OSC.swift): title, working directory, hyperlinks, notifications, clipboard, colors; DECRQSS.

use crate::cell::{Color, Link, flag};
use crate::sync::Shape;
use crate::term::{Term, mode};

/// What an OSC 9 is (Ghostty's osc9 parser): ConEmu's commands (a progress bar, a working directory, a prompt starts:
/// OSC 133 A; the others not modeled), or a notification with the whole text as its body.
pub(crate) enum ConEmu<'a> {
    Notify,
    Progress(&'a [u8]),
    Cwd(&'a [u8]),
    Prompt,
    Other,
}

pub(crate) fn conemu(payload: &[u8]) -> ConEmu<'_> {
    let semi = payload.get(1) == Some(&b';');
    match (payload.first(), payload.get(1)) {
        (Some(b'1'), Some(b';')) => ConEmu::Other,
        (Some(b'1'), Some(b'0')) if payload.len() == 2 || payload.len() >= 4 && payload[2] == b';' && (b'0'..=b'3').contains(&payload[3]) => ConEmu::Other,
        (Some(b'1'), Some(b'1')) if payload.get(2) == Some(&b';') => ConEmu::Other,
        (Some(b'1'), Some(b'2')) => ConEmu::Prompt,
        (Some(b'5'), _) => ConEmu::Other,
        (Some(b'2' | b'3' | b'6' | b'7' | b'8'), _) if semi => ConEmu::Other,
        (Some(b'4'), _) if semi && payload.get(2).is_some_and(|state| (b'0'..=b'4').contains(state)) => ConEmu::Progress(&payload[2..]),
        (Some(b'9'), _) if semi => ConEmu::Cwd(&payload[2..]),
        _ => ConEmu::Notify,
    }
}

/// `text` cut to at most `bytes`, at a character's start.
fn cut(text: &str, bytes: usize) -> &str {
    &text[..(0..=bytes.min(text.len())).rev().find(|at| text.is_char_boundary(*at)).unwrap_or(0)]
}

impl Term {
    /// A whole OSC string; `bell`: it ended with BEL (replies end the same way).
    pub(crate) fn command(&mut self, data: &[u8], bell: bool) {
        let split = data.iter().position(|byte| *byte == b';').unwrap_or(data.len());
        let (number, payload) = (&data[..split], data.get(split + 1..).unwrap_or_default());
        let text = || std::str::from_utf8(payload).ok().map(str::to_string);
        // Without a `;`, only the color commands mean something (Ghostty's parsers want what follows it).
        if split == data.len() {
            return self.colors(number, payload, bell);
        }
        match number {
            b"0" | b"2" => {
                // Up to 1024 bytes (Ghostty's windowTitle cuts longer ones; here at a character's start).
                if let Some(text) = text().map(|text| cut(&text, 1024).to_string()) {
                    if self.meta.title != text {
                        self.meta.title = text;
                        self.meta_version = self.next();
                    }
                }
            }
            b"7" => self.cwd(payload),
            b"8" => self.hyperlink(payload),
            b"9" => match conemu(payload) {
                ConEmu::Cwd(dir) => self.cwd(dir),
                ConEmu::Prompt => self.semantic(b"A"),
                _ => {}
            },
            b"133" => self.semantic(payload),
            b"22" => self.pointer(payload),
            b"21" => self.kitty_colors(payload, bell),
            b"72" => self.kitty_drop(payload, bell),
            b"1337" => {
                if let Some(dir) = payload.strip_prefix(b"CurrentDir=").filter(|dir| !dir.is_empty()) {
                    self.cwd(dir);
                }
            }
            // Ghostty ignores icon names; the remaining commands are handled by notes.rs.
            b"1" | b"777" | b"52" | b"5522" | b"7501" => {}
            _ => self.colors(number, payload, bell),
        }
    }

    /// OSC 7 (and 9;9, 1337's CurrentDir): the working directory as the program reported it, up to 4096 bytes (Ghostty
    /// keeps the URL unparsed for its embedder); empty clears it.
    fn cwd(&mut self, url: &[u8]) {
        let Ok(url) = std::str::from_utf8(url).map(|url| cut(url, 4096)) else { return };
        if self.meta.cwd != url {
            self.meta.cwd = url.to_string();
            self.meta_version = self.next();
        }
    }

    /// OSC 8: `params;uri` (params `key=value` joined by `:`; `id` names the link); an empty URI ends it.
    fn hyperlink(&mut self, payload: &[u8]) {
        let Some(split) = payload.iter().position(|byte| *byte == b';') else { return };
        let (params, uri) = (&payload[..split], &payload[split + 1..]);
        let id = params.split(|byte| *byte == b':').find_map(|pair| pair.strip_prefix(b"id=")).filter(|id| !id.is_empty());
        let id = id.map(|id| String::from_utf8_lossy(id).into_owned());
        self.cursor.pen.link = match (uri.is_empty(), id) {
            (true, None) => None,
            (true, Some(_)) => return,
            (false, id) => Some(Box::new(Link { id, uri: String::from_utf8_lossy(uri).into_owned() })),
        };
    }

    /// DECRQSS (DCS $ q ... ST): the pen (m), the scroll region (r), the cursor style (SP q).
    pub(crate) fn status_request(&mut self, data: &[u8]) {
        if data.len() > 2 || !self.config.answers.extended {
            return;
        }
        let body = match data {
            b"m" => {
                let style = self.cursor.pen.style;
                let mut out = String::from("0");
                for (bit, code) in [(flag::BOLD, "1"), (flag::FAINT, "2"), (flag::ITALIC, "3")] {
                    if style.flags & bit != 0 {
                        out += &format!(";{code}");
                    }
                }
                match style.flags >> 8 & 7 {
                    0 => {}
                    1 => out += ";4",
                    kind => out += &format!(";4:{kind}"),
                }
                for (bit, code) in [(flag::OVERLINE, "53"), (flag::BLINK, "5"), (flag::INVERSE, "7"), (flag::INVISIBLE, "8"), (flag::STRIKE, "9")] {
                    if style.flags & bit != 0 {
                        out += &format!(";{code}");
                    }
                }
                for (color, base, bright, direct) in [(style.fg, 3, 9, 38), (style.bg, 4, 10, 48)] {
                    out += &match color {
                        Color::Default => String::new(),
                        Color::Index(index @ 16..) => format!(";{direct}:5:{index}"),
                        Color::Index(index @ 8..) => format!(";{bright}{}", index - 8),
                        Color::Index(index) => format!(";{base}{index}"),
                        Color::Rgb(r, g, b) => format!(";{direct}:2::{r}:{g}:{b}"),
                    };
                }
                out + "m"
            }
            b"r" => format!("{};{}r", self.top + 1, self.bottom + 1),
            b"s" if self.get(mode::MARGINS) => format!("{};{}s", self.left + 1, self.right + 1),
            b" q" => {
                let blink = self.get(mode::BLINK);
                let base = match self.shape {
                    Shape::Block => 1,
                    Shape::Underline => 3,
                    Shape::Bar => 5,
                };
                format!("{} q", base + usize::from(!blink))
            }
            _ => String::new(),
        };
        self.respond(&format!("\x1bP{}$r{body}\x1b\\", usize::from(!body.is_empty())));
    }

    /// XTGETTCAP (DCS + q NAME;... ST, names hex-encoded, any case): each capability of Ghostty's terminfo entry
    /// (`src/terminfo.txt`) answered alone, `DCS 1 + r NAME=VALUE ST` (a flag without `=VALUE`), `TN` with the
    /// configured name (none: not answered, nor any name not there).
    pub(crate) fn capabilities(&mut self, data: &[u8]) {
        static TERMINFO: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
        let terminfo = TERMINFO.get_or_init(|| include_str!("terminfo.txt").lines().filter_map(|line| Some((line.split(' ').next()?, line))).rev().collect());
        let upper = data.to_ascii_uppercase();
        // Each capability is answered once per request, however often it is named: an answer is never more than the
        // entry holds (a request repeating one name no longer fills the program's input eightfold).
        let mut asked = std::collections::HashSet::new();
        for key in upper.split(|byte| *byte == b';').filter_map(|key| std::str::from_utf8(key).ok()).filter(|key| asked.insert(*key)) {
            let hex = |text: &str| text.bytes().map(|byte| format!("{byte:02X}")).collect::<String>();
            let answer = match key {
                "544E" => (1..=128).contains(&self.config.terminfo.len()).then(|| format!("{key}={}", hex(&self.config.terminfo))),
                _ => terminfo.get(key).map(|line| line.replacen(' ', "=", 1)),
            };
            if let Some(answer) = answer {
                self.respond(&format!("\x1bP1+r{answer}\x1b\\"));
            }
        }
    }
}

#[cfg(test)]
#[path = "osc.test.rs"]
mod tests;
