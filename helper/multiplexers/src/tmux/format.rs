//! tmux command lines both ways: reading the commands a line holds (to know what each reply answers) and quoting
//! arguments for lines we write. A reply is read through the format of the command that asked.
use crate::simd;

/// The commands of a line (`;` separates them), each as its words with quotes and escapes resolved. The words'
/// bytes go to `bytes`: one buffer for the whole line.
pub fn commands<'a>(line: &[u8], bytes: &'a mut Vec<u8>) -> Vec<Vec<&'a [u8]>> {
    bytes.clear();
    // Each word's range in `bytes`; None where a command ends.
    let mut words = Vec::new();
    let (mut start, mut quoted, mut inside) = (0, false, None::<u8>);
    let mut at = 0;
    for _ in 0..=line.len() {
        // Plain bytes up to the next one that means something here, copied at once.
        let rest = line.get(at..).unwrap_or_default();
        let run = match inside {
            None => rest
                .iter()
                .position(|b| matches!(b, b'"' | b'\'' | b' ' | b'\t')),
            Some(b'"') => simd::find(rest, b'"', b'\\'),
            Some(close) => simd::find(rest, close, close),
        }
        .unwrap_or(rest.len());
        bytes.extend_from_slice(&rest[..run]);
        at += run;
        // The end of the line ends the last word too.
        let byte = line.get(at).copied();
        at += 1;
        match (inside, byte) {
            (Some(b'"'), Some(b'\\')) => {
                let digits = line
                    .get(at..at + 3)
                    .filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
                match digits {
                    Some(digits) => {
                        bytes.push(digits.iter().fold(0u8, |value, digit| {
                            value.wrapping_mul(8).wrapping_add(digit - b'0')
                        }));
                        at += 3;
                    }
                    None => {
                        bytes.extend(line.get(at));
                        at += 1;
                    }
                }
            }
            (Some(_), Some(_)) => inside = None,
            (None, Some(b'"' | b'\'')) => (inside, quoted) = (byte, true),
            _ => {
                let word = &bytes[start..];
                if quoted || !word.is_empty() {
                    words.push((quoted || word != b";").then_some((start, bytes.len())));
                }
                (start, quoted) = (bytes.len(), false);
                if byte.is_none() {
                    break;
                }
            }
        }
    }
    let bytes: &'a [u8] = bytes;
    let mut commands = vec![Vec::new()];
    for word in words {
        match word {
            Some((start, end)) => commands.last_mut().unwrap().push(&bytes[start..end]),
            None => commands.push(Vec::new()),
        }
    }
    commands.retain(|command| !command.is_empty());
    commands
}

/// The value after flag `-x` in a command's words.
pub fn flag<'a>(words: &[&'a [u8]], flag: &str) -> Option<&'a [u8]> {
    let index = words.iter().position(|word| *word == flag.as_bytes())?;
    words.get(index + 1).copied()
}

/// The format variables replies are read by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    WindowId,
    PaneId,
    PaneWidth,
    PaneHeight,
    SessionId,
    WindowLayout,
    WindowVisibleLayout,
    WindowName,
    WindowRawFlags,
    WindowActive,
    PaneTitle,
    PaneCurrentCommand,
    PaneCurrentPath,
    PaneActive,
    SessionName,
    ClientName,
    ClientWidth,
    ClientHeight,
    AutomaticRename,
    WindowAffinity,
    PanePid,
    ServerPid,
    ClientPid,
    PaneTty,
}

impl Field {
    /// The field tmux calls `name`.
    fn named(name: &[u8]) -> Option<Field> {
        Some(match name {
            b"window_id" => Field::WindowId,
            b"pane_id" => Field::PaneId,
            b"pane_width" => Field::PaneWidth,
            b"pane_height" => Field::PaneHeight,
            b"session_id" => Field::SessionId,
            b"window_layout" => Field::WindowLayout,
            b"window_visible_layout" => Field::WindowVisibleLayout,
            b"window_name" => Field::WindowName,
            b"window_raw_flags" => Field::WindowRawFlags,
            b"window_active" => Field::WindowActive,
            b"pane_title" => Field::PaneTitle,
            b"pane_current_command" => Field::PaneCurrentCommand,
            b"pane_current_path" => Field::PaneCurrentPath,
            b"pane_active" => Field::PaneActive,
            b"session_name" => Field::SessionName,
            b"client_name" => Field::ClientName,
            b"client_width" => Field::ClientWidth,
            b"client_height" => Field::ClientHeight,
            b"automatic-rename" => Field::AutomaticRename,
            b"pane_tty" => Field::PaneTty,
            b"@dispatch-window" => Field::WindowAffinity,
            b"pane_pid" => Field::PanePid,
            b"pid" => Field::ServerPid,
            b"client_pid" => Field::ClientPid,
            _ => return None,
        })
    }
}

/// The field each `|`-separated part of a format names (`#{name}` or `#{modifiers:name}`); None for anything else.
pub fn fields(format: &[u8]) -> Vec<Option<Field>> {
    let (mut fields, mut depth, mut start, mut colon) = (Vec::new(), 0usize, 0, None);
    // Only braces, bars and colons matter; the end closes the last part.
    for at in simd::positions(format, *b"{}|:").chain([format.len()]) {
        match format.get(at) {
            Some(b'{') => depth += 1,
            Some(b'}') => depth = depth.saturating_sub(1),
            Some(b':') => colon = Some(at),
            // A `|` inside braces (a modifier's pattern) belongs to the part.
            Some(b'|') if depth != 0 => {}
            _ => {
                let inner = format[start..at]
                    .strip_prefix(b"#{")
                    .and_then(|inner| inner.strip_suffix(b"}"));
                let name =
                    inner.map(|inner| colon.map_or(inner, |colon| &format[colon + 1..at - 1]));
                // `commands` has already decoded the quoted substitution's octal escapes.
                let automatic = format[start..at].ends_with(b",#{b:pane_start_command},#{window_name}}}");
                fields.push(if automatic { Some(Field::WindowName) } else { name.and_then(Field::named) });
                (start, colon) = (at + 1, None);
            }
        }
    }
    fields
}

/// A reply line's values by field.
#[derive(Debug, Default)]
pub struct Record<'a>([Option<&'a [u8]>; Field::PaneTty as usize + 1]);

impl<'a> Record<'a> {
    /// A reply line cut into the format's fields (the last takes the rest, `|` included).
    pub fn new(fields: &[Option<Field>], line: &'a [u8]) -> Self {
        let (mut record, mut start) = (Self::default(), 0);
        // Every `|` in one pass; the part after the last field's start is all the last field's.
        let bars = simd::positions(line, *b"||||").take(fields.len().saturating_sub(1));
        for (field, end) in fields.iter().zip(bars.chain([line.len()])) {
            if let Some(field) = field {
                record.set(*field, &line[start..end]);
            }
            start = end + 1;
        }
        record
    }
    pub fn get(&self, field: Field) -> Option<&'a [u8]> {
        self.0[field as usize]
    }
    pub fn set(&mut self, field: Field, value: &'a [u8]) {
        self.0[field as usize] = Some(value);
    }
}

/// An argument for a command line: in double quotes, with `\`, `"`, `$`, `` ` ``, `!` and control characters escaped.
pub fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' | '"' | '$' => {
                quoted.push('\\');
                quoted.push(character);
            }
            '`' | '!' => quoted.push_str(&format!("\\{:03o}", character as u32)),
            control if (control as u32) < 32 || control == '\x7f' => {
                quoted.push_str(&format!("\\{:03o}", control as u32))
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod quote_tests {
    use super::quote;

    #[test]
    fn quote_escapes_backticks_and_bangs() {
        assert_eq!(quote("$(id)`id`!1"), "\"\\$(id)\\140id\\140\\0411\"");
    }
}
