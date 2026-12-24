//! What a program reports about itself (Ghostty's parsers and stream handler; the records' rules libghostty-vt gives its
//! embedders): the pointer shape over it (OSC 22), its progress (OSC 9;4, ConEmu's), its status records (OSC 7501:
//! one per id, a report replaces its record, `clear` removes it and those beneath it; a new prompt or the program's
//! exit ends working and blocked ones; at most `STATUS`, the longest unchanged going first). And the status as bytes,
//! for a receiver.

use crate::notes::Notes;
use crate::render::Target;
use crate::sync::{Activity, Need, POINTERS, Pointer, Progress, Record, STATUS, Status};
use crate::term::Term;

const ACTIVITIES: [(&str, Activity); 5] = [("idle", Activity::Idle), ("working", Activity::Working), ("done", Activity::Done), ("blocked", Activity::Blocked), ("error", Activity::Error)];
const NEEDS: [(&str, Need); 3] = [("permission", Need::Permission), ("question", Need::Question), ("auth", Need::Auth)];

/// Bytes of a name (an `app`, each part of an `id`), of a value.
fn name(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(byte))
}

fn value(text: &[u8]) -> bool {
    text.iter().all(|byte| byte.is_ascii_alphanumeric() || b"_.+-,/=".contains(byte))
}

/// A report's text: base64 of UTF-8 without control characters, at most `max` bytes (else the report is discarded).
fn text(encoded: &[u8], max: usize) -> Option<String> {
    let text = String::from_utf8(crate::base64::decode(encoded, encoded.ends_with(b"="), true)?).ok()?;
    (text.len() <= max && !text.chars().any(|char| char < ' ' || ('\x7f'..='\u{9f}').contains(&char))).then_some(text)
}

/// An OSC 7501 report checked as Ghostty's parser checks it: None to discard it, else whether it clears and the record
/// it makes (for a clear, only its id: empty for every record).
fn report(body: &[u8]) -> Option<(bool, Record)> {
    // `key=value` pairs by `:`, both trimmed; a value with a byte outside the alphabet does not count.
    let pairs: Vec<(&[u8], &[u8])> = body.split(|byte| *byte == b':').filter_map(|pair| {
        let at = pair.iter().position(|byte| *byte == b'=')?;
        Some((pair[..at].trim_ascii(), pair[at + 1..].trim_ascii()))
    }).collect();
    fn values<'a>(pairs: &[(&'a [u8], &'a [u8])], key: &[u8]) -> Vec<&'a [u8]> {
        pairs.iter().filter(|(each, value)| *each == key && self::value(value)).map(|(_, value)| *value).collect()
    }
    let values = |key: &[u8]| values(&pairs, key);
    let last = |key: &[u8]| values(key).last().copied();
    (pairs.iter().all(|(key, _)| key.len() <= 16)).then_some(())?;
    for id in values(b"id") {
        let parts: Vec<&[u8]> = id.split(|byte| *byte == b'/').collect();
        (id.len() <= 128 && parts.len() <= 8 && parts.iter().all(|part| part.len() <= 32 && name(part))).then_some(())?;
    }
    for (key, max) in [(&b"app"[..], 32), (b"title", 256), (b"msg", 2732)] {
        values(key).iter().all(|value| value.len() <= max).then_some(())?;
    }
    let (title, message) = (last(b"title").map(|title| text(title, 192)), last(b"msg").map(|message| text(message, 2048)));
    let (title, message) = (title.unwrap_or(Some(String::new()))?, message.unwrap_or(Some(String::new()))?);
    let state = last(b"state")?;
    let activity = ACTIVITIES.iter().find(|(name, _)| name.as_bytes() == state).map(|(_, activity)| *activity).or((state == b"clear").then_some(Activity::Idle))?;
    let busy = matches!(activity, Activity::Working | Activity::Blocked);
    let progress = last(b"progress").filter(|_| busy).and_then(|text| {
        let digits = (!text.is_empty() && text.iter().all(u8::is_ascii_digit)).then_some(text)?;
        digits.iter().try_fold(0u16, |value, digit| Some(value * 10 + u16::from(digit - b'0')).filter(|value| *value <= 100)).map(|value| value as u8)
    });
    Some((state == b"clear", Record {
        id: String::from_utf8_lossy(last(b"id").unwrap_or_default()).into_owned(),
        activity,
        need: last(b"kind").filter(|_| activity == Activity::Blocked).and_then(|kind| NEEDS.iter().find(|(name, _)| name.as_bytes() == kind)).map(|(_, need)| *need),
        progress,
        app: last(b"app").filter(|app| name(app)).map_or(String::new(), |app| String::from_utf8_lossy(app).into_owned()),
        title,
        message,
        serial: 0,
    }))
}

impl Term {
    /// OSC 22: a pointer shape by name (CSS's or X11's); empty: the default, text; unknown: nothing.
    pub(crate) fn pointer(&mut self, name: &[u8]) {
        if let Some(found) = if name.is_empty() { Some(Pointer::Text) } else { POINTERS.iter().find(|(each, _)| each.as_bytes() == name).map(|(_, pointer)| *pointer) } {
            self.pointer = found;
        }
    }

    /// The program exited: working and blocked status records end (libghostty-vt's rule for its embedders).
    pub fn exit(&mut self) {
        self.notes.transient();
        self.publish();
        self.commit();
    }
}

impl Notes {
    /// The status as `change` leaves it (marked changed when it is not the same).
    fn status_mut(&mut self, change: impl FnOnce(&mut Status)) {
        let before = self.status.clone();
        change(&mut self.status);
        self.changed |= self.status != before;
    }

    /// OSC 9;4: `STATE[;VALUE]`, 0 removes the bar, 1 set (0% unless given), 2 error, 3 indeterminate, 4 paused; a
    /// value is clamped to 100, none when it is not a number.
    pub(crate) fn progress(&mut self, data: &[u8]) {
        let value = match data.get(1..) {
            Some([b';', digits @ ..]) => crate::prompt::number::<usize>(digits, false).map(|value| value.min(100) as u8),
            _ => None,
        };
        let given = data.get(1) == Some(&b';');
        let progress = match data.first() {
            Some(b'1') => Some(Progress::Set(if given { value } else { Some(0) })),
            Some(b'2') => Some(Progress::Error(value)),
            Some(b'3') => Some(Progress::Indeterminate),
            Some(b'4') => Some(Progress::Pause(value)),
            _ => None,
        };
        self.status_mut(|status| status.progress = progress);
    }

    /// OSC 7501: `?` asks whether the protocol is known (the reply lists its states and kinds, as Ghostty's), else a
    /// report (`key=value` by `:`) for its record.
    pub(crate) fn status(&mut self, body: &[u8], bell: bool) {
        if body.len() > 4096 - "\x1b]7501;\x1b\\".len() {
            return;
        }
        if body == b"?" {
            if self.extended {
                self.respond(&format!("\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth{}", if bell { "\x07" } else { "\x1b\\" }));
            }
            return;
        }
        let Some((clear, mut record)) = report(body) else { return };
        if !clear {
            self.serial += 1;
            record.serial = self.serial;
        }
        self.status_mut(|status| {
            let records = &mut status.records;
            if clear {
                // The record of its id and those beneath it; every one without an id.
                let beneath = |each: &String| record.id.is_empty() || *each == record.id || each.strip_prefix(record.id.as_str()).is_some_and(|rest| rest.starts_with('/'));
                records.retain(|each| !beneath(&each.id));
            } else {
                records.retain(|each| each.id != record.id);
                if records.len() >= STATUS {
                    records.remove(0);
                }
                records.push(record);
            }
        });
    }

    /// A new prompt (or the program's exit): working and blocked records end.
    pub(crate) fn transient(&mut self) {
        self.status_mut(|status| status.records.retain(|each| !matches!(each.activity, Activity::Working | Activity::Blocked)));
    }
}

impl Status {
    /// What turns a receiver showing status `a` (None: a new terminal's) into one showing `b`, for a target that shows
    /// status (else nothing): `OSC 9 ; 4 ; STATE ; VALUE`, the records again from a clear (`OSC 7501 ; state=clear`, then
    /// each report in order); not the bells (a receiving terminal rings from each `Event::render`). Apart from
    /// `render`'s: a status is shown on its own, not as part of a frame. A frame's bytes may end the receiver's working
    /// and blocked records (a prompt start, OSC 133, as a terminal reads it): after bytes holding `OSC 133`, pass None.
    pub fn render(a: Option<&Status>, b: &Status, target: &Target) -> Vec<u8> {
        if !target.status {
            return Vec::new();
        }
        let (a, mut text) = (a.cloned().unwrap_or_default(), String::new());
        if a.progress != b.progress {
            let number = |value: Option<u8>| value.map_or(String::new(), |value| format!(";{value}"));
            text += &match b.progress {
                None => "\x1b]9;4;0\x1b\\".into(),
                Some(Progress::Set(value)) => format!("\x1b]9;4;1{}\x1b\\", if value.is_some() { number(value) } else { ";".into() }),
                Some(Progress::Error(value)) => format!("\x1b]9;4;2{}\x1b\\", number(value)),
                Some(Progress::Indeterminate) => "\x1b]9;4;3\x1b\\".into(),
                Some(Progress::Pause(value)) => format!("\x1b]9;4;4{}\x1b\\", number(value)),
            };
        }
        if a.records != b.records {
            text += "\x1b]7501;state=clear\x1b\\";
            for record in &b.records {
                text += &format!("\x1b]7501;state={}", ACTIVITIES.iter().find(|(_, each)| *each == record.activity).unwrap().0);
                for (key, value) in [("id", crate::render::osc_text(&record.id).into_owned()), ("app", crate::render::osc_text(&record.app).into_owned()), ("title", crate::base64::encode(record.title.as_bytes())), ("msg", crate::base64::encode(record.message.as_bytes()))] {
                    if !value.is_empty() {
                        text += &format!(":{key}={value}");
                    }
                }
                if let Some(need) = record.need {
                    text += &format!(":kind={}", NEEDS.iter().find(|(_, each)| *each == need).unwrap().0);
                }
                if let Some(progress) = record.progress {
                    text += &format!(":progress={progress}");
                }
                text += "\x1b\\";
            }
        }
        text.into_bytes()
    }
}

#[cfg(test)]
#[path = "status.test.rs"]
mod tests;
