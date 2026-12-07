//! Semantic prompts (OSC 133, Ghostty's Terminal.semanticPrompt and the places it marks rows): the pen says what the
//! cells it writes are (output, input, a prompt), rows are marked where a prompt starts or goes on, each step of a
//! command is an event; `ED 2` at a prompt keeps the screen in the scrollback, a resize clears the prompt the shell
//! redraws.

use crate::cell::{Line, Prompt, Semantic};
use crate::notes::Notes;
use crate::sync::{Click, Event, Step};
use crate::term::{Redraw, Term};

/// A whole number as Ghostty's lib.parseInt reads one: digits, a sign only for signed numbers.
pub(crate) fn number<T: std::str::FromStr>(text: &[u8], signed: bool) -> Option<T> {
    let digits = if signed { text.strip_prefix(b"+").or_else(|| text.strip_prefix(b"-")).unwrap_or(text) } else { text };
    (!digits.is_empty() && digits.iter().all(u8::is_ascii_digit)).then_some(())?;
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// A `$'...'` or `'...'` quoted command line with printf %q escapes, as Ghostty decodes it (None: malformed).
fn unquote(text: &[u8]) -> Option<Vec<u8>> {
    let data = match text {
        [b'$', b'\'', inner @ .., b'\''] => inner,
        [b'$', b'\'', ..] => return None,
        [b'\'', inner @ .., b'\''] => inner,
        [b'\'', ..] => return None,
        _ => text,
    };
    let (mut out, mut at) = (Vec::new(), 0);
    while at < data.len() {
        if data[at] != b'\\' {
            out.push(data[at]);
            at += 1;
            continue;
        }
        out.push(match data.get(at + 1)? {
            byte @ (b' ' | b'\\' | b'"' | b'\'' | b'$') => *byte,
            b'e' => 0x1B,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0B,
            _ => return None,
        });
        at += 2;
    }
    Some(out)
}

/// A percent-encoded command line (Ghostty's urlPercentDecode, which wants two more bytes after each `%` and one past
/// them).
fn unpercent(text: &[u8]) -> Option<Vec<u8>> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < text.len() {
        if text[at] != b'%' {
            out.push(text[at]);
            at += 1;
            continue;
        }
        let digits = text.get(at + 1..at + 3).filter(|_| at + 2 < text.len())?;
        out.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok().filter(|_| digits.iter().all(u8::is_ascii_hexdigit))?);
        at += 3;
    }
    Some(out)
}

/// An OSC 133 command: its letter, then `;` and options (`key=value` by `;`; D's first one is the exit code). None: L
/// with options, or no `;` after the letter.
fn parse(payload: &[u8]) -> Option<(u8, Options<'_>)> {
    let (letter, rest) = payload.split_first()?;
    match rest {
        [] => Some((*letter, Options(&[]))),
        [b';', options @ ..] if *letter != b'L' => Some((*letter, Options(options))),
        _ => None,
    }
}

struct Options<'a>(&'a [u8]);

impl<'a> Options<'a> {
    fn get(&self, key: &[u8]) -> Option<&'a [u8]> {
        self.0.split(|byte| *byte == b';').find_map(|field| field.strip_prefix(key)?.strip_prefix(b"="))
    }

    /// The prompt's kind (`k`): 0 the primary one, 1 a right one, 2 a continuation, 3 a secondary one.
    fn kind(&self) -> Option<u8> {
        [&b"i"[..], b"r", b"c", b"s"].iter().position(|name| self.get(b"k") == Some(name)).map(|at| at as u8)
    }
}

impl Notes {
    /// OSC 133's step through a command, an event; a new prompt ends working and blocked status records.
    pub(crate) fn semantic(&mut self, payload: &[u8]) {
        let Some((letter, options)) = parse(payload) else { return };
        let step = match letter {
            b'A' | b'N' | b'P' => {
                self.transient();
                Step::Prompt(options.kind().unwrap_or(0))
            }
            b'B' | b'I' => Step::Input,
            b'C' => {
                let line = options.get(b"cmdline").map(unquote).or_else(|| options.get(b"cmdline_url").map(unpercent)).flatten().unwrap_or_default();
                Step::Output(String::from_utf8_lossy(&line).into_owned())
            }
            b'D' => {
                let code = options.0.split(|byte| *byte == b';').next().and_then(|first| number(first, true));
                Step::End(code, String::from_utf8_lossy(options.get(b"err").unwrap_or_default()).into_owned())
            }
            _ => return,
        };
        self.event(Event::Step(step));
    }
}

impl Term {
    /// OSC 133 on the screen: what the pen writes, rows marked, a fresh line for a prompt, how a click in it and a
    /// resize treat it.
    pub(crate) fn semantic(&mut self, payload: &[u8]) {
        let Some((letter, options)) = parse(payload) else { return };
        match letter {
            b'L' => self.fresh_line(),
            b'A' | b'N' => {
                self.fresh_line();
                self.prompt_start(options.kind());
                if let Some(redraw) = options.get(b"redraw").and_then(|value| [(&b"0"[..], Redraw::None), (b"1", Redraw::All), (b"last", Redraw::Last)]
                    .into_iter().find(|(name, _)| *name == value)) {
                    self.redraw = redraw.1;
                }
                let events = options.get(b"click_events").and_then(|value| [(&b"1"[..], Click::Absolute), (b"2", Click::Relative)].into_iter().find(|(name, _)| *name == value));
                let cl = || options.get(b"cl").and_then(|value| [(&b"line"[..], Click::Line), (b"m", Click::Multiple), (b"v", Click::Vertical), (b"w", Click::Smart)]
                    .into_iter().find(|(name, _)| *name == value));
                if let Some((_, click)) = events.or_else(cl) {
                    self.buffers[usize::from(self.alt)].click = click;
                }
            }
            b'P' => self.prompt_start(options.kind()),
            b'B' | b'I' => self.pen(Semantic::Input, letter == b'I'),
            b'C' => {
                self.pen(Semantic::Output, false);
                // At the first column of a prompt row, the output overwrites the prompt (fish, which marks no
                // continuation lines): the row is no longer one.
                if self.line(self.cursor.y).prompt != Prompt::None && self.cursor.x == 0 {
                    self.mark(Prompt::None);
                }
            }
            b'D' => self.pen(Semantic::Output, false),
            _ => {}
        }
    }

    /// The pen writes `semantic` from now on; `eol`: it goes back to output at the next line feed.
    fn pen(&mut self, semantic: Semantic, eol: bool) {
        self.cursor.pen.style.set_semantic(semantic);
        self.cursor.eol = eol;
    }

    /// A prompt starts at the cursor: the pen writes prompt and the row is marked (where a prompt starts, or for
    /// continuation and secondary prompts as going on).
    fn prompt_start(&mut self, kind: Option<u8>) {
        self.pen(Semantic::Prompt, false);
        self.mark(if kind.unwrap_or(0) >= 2 { Prompt::Continuation } else { Prompt::Start });
    }

    /// The cursor's row marked.
    fn mark(&mut self, prompt: Prompt) {
        let y = self.cursor.y;
        if self.line(y).prompt != prompt {
            self.line_mut(y).prompt = prompt;
        }
    }

    /// The cursor to the start of a line: a new one unless it is at the first column (the left margin; from left of it,
    /// the first column).
    pub(crate) fn fresh_line(&mut self) {
        let margin = if self.cursor.x < self.left { 0 } else { self.left };
        if self.cursor.x != margin {
            self.carriage_return();
            self.index();
        }
    }

    /// After a line feed (Ghostty's index): input that ends with the line ends, else the new row goes on with the
    /// prompt or input the pen writes.
    #[inline]
    pub(crate) fn fed(&mut self) {
        if self.cursor.pen.style.semantic() != Semantic::Output {
            if self.cursor.eol {
                self.pen(Semantic::Output, false);
            } else {
                self.mark(Prompt::Continuation);
            }
        }
    }

    /// After a wrap's line feed (Ghostty's printWrap): the pen writes what it wrote before it; a prompt goes on.
    pub(crate) fn wrapped(&mut self, semantic: Semantic, eol: bool) {
        self.pen(semantic, eol);
        if semantic == Semantic::Prompt {
            self.mark(Prompt::Continuation);
        }
    }

    /// The last row with text, or a prompt mark below it, is a prompt (Ghostty's eraseDisplay complete on the primary
    /// screen): `ED 2` then keeps the screen in the scrollback.
    pub(crate) fn at_prompt(&self) -> bool {
        (0..self.rows).rev().map(|y| self.line(y)).find(|line| line.prompt != Prompt::None || (0..self.cols).any(|x| line.written(x)))
            .is_some_and(|line| line.prompt != Prompt::None)
    }
}

/// After a resize (Ghostty's clearPromptForRedraw), with the cursor at row `y` of `lines` writing input or a prompt: the
/// prompt the shell redraws is cleared (its cells, not its rows' marks or wrap flags): the cursor's row (`Last`), or
/// from the row its prompt starts on to the end (`All`; the start found as Ghostty's promptIterator going up: the
/// nearest marked row, then up through continuations to a start, or the topmost continuation before an unmarked row).
pub(crate) fn redraw(lines: &mut [Line], y: usize, redraw: Redraw) {
    let start = match redraw {
        Redraw::None => return,
        Redraw::Last => Some(y),
        Redraw::All => (0..=y).rev().find(|at| lines[*at].prompt != Prompt::None).map(|found| match lines[found].prompt {
            Prompt::Start => found,
            _ => (0..found).rev().find(|at| lines[*at].prompt != Prompt::Continuation).map_or(found, |above| match lines[above].prompt {
                Prompt::Start => above,
                _ => above + 1,
            }),
        }),
    };
    let end = if redraw == Redraw::Last { y + 1 } else { lines.len() };
    for line in lines[start.unwrap_or(end)..end].iter_mut() {
        let cols = line.cells.len();
        let (wrapped, prompt) = (line.wrapped, line.prompt);
        line.reset(cols, crate::cell::Color::Default);
        (line.wrapped, line.prompt) = (wrapped, prompt);
    }
}

/// The receiver's pen made to write `semantic` (`OSC 133 ; D` output, `B` input, `P` a prompt, which marks the
/// cursor's row: `marks` sets every row's mark after the cells).
pub(crate) fn pen(out: &mut crate::render::Out, semantic: Semantic) {
    if out.model.cursor.pen.style.semantic() != semantic {
        out.emit(["\x1b]133;D\x1b\\", "\x1b]133;B\x1b\\", "\x1b]133;P;k=i\x1b\\"][semantic as usize].as_bytes());
    }
}

/// The receiver's rows of the buffer shown marked as `rows` (`OSC 133 ; P ; k=i` a start, `k=s` a continuation, `C` at
/// the first column none; each sets the pen too).
pub(crate) fn marks(out: &mut crate::render::Out, rows: &[crate::sync::Row]) {
    for (y, row) in rows.iter().enumerate() {
        let want = row.line.prompt;
        if out.model.line(y).prompt != want {
            out.goto(0, y);
            out.emit(match want {
                Prompt::Start => b"\x1b]133;P;k=i\x1b\\".as_slice(),
                Prompt::Continuation => b"\x1b]133;P;k=s\x1b\\",
                Prompt::None => b"\x1b]133;C\x1b\\",
            });
        }
    }
}

/// The prompt's click (`OSC 133 ; A ; cl=` or `click_events=` at a row that starts a prompt, else the first; then the
/// marks again), and a pen that writes a prompt (set at a marked row, with that row's kind of mark: at none, the row the
/// cursor is on is marked too).
pub(crate) fn send(out: &mut crate::render::Out, display: &crate::sync::Display, rows: &[crate::sync::Row]) {
    if out.model.buffers[usize::from(out.model.alt)].click != display.click {
        let option = ["", "cl=line", "cl=m", "cl=v", "cl=w", "click_events=1", "click_events=2"][display.click as usize];
        let at = rows.iter().position(|row| row.line.prompt == Prompt::Start).unwrap_or(0);
        out.goto(0, at);
        out.emit(format!("\x1b]133;A;{option}\x1b\\").as_bytes());
        marks(out, rows);
    }
    if display.semantic == Semantic::Prompt && out.model.cursor.pen.style.semantic() != Semantic::Prompt {
        if let Some(at) = rows.iter().position(|row| row.line.prompt != Prompt::None) {
            out.goto(0, at);
            out.emit(if rows[at].line.prompt == Prompt::Start { b"\x1b]133;P;k=i\x1b\\".as_slice() } else { b"\x1b]133;P;k=s\x1b\\" });
        } else {
            pen(out, Semantic::Prompt);
        }
    }
}
