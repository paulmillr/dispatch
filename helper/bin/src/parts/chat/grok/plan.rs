//! The review of a plan (1.0.122): `exit_plan_mode` shows the plan, a row of letters that decide on it and, under both, a
//! box for what to change. The letters count only while the plan has the keys; in the box they are text. Its lower edge
//! says which review it is ('Fixture One · plan approval'), the hints under it who has the keys.
use super::{boxed, error, frame, holds, key, lines, minimal, unavailable, Reply, Screen, Step, AGENT};
use crate::parts::chat::{backend, codex::native::menu::Input};
use messages::api::{ChatChoice as Choice, ChatQuestion as Question};
use std::io::Error;
use term::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Focus {
    Plan,
    Prompt,
    /// A comment on one of its lines is being written, or the hints say nothing of these.
    Other,
}

pub(super) fn focus(screen: &Screen) -> Option<Focus> {
    let all = lines(&screen.text)?;
    if let Some((focus, _)) = minimal::review(&all) {
        return Some(focus);
    }
    let frame = frame(&all)?;
    let last = frame.label.rsplit(" · ").next()?;
    if last.starts_with("commenting L") {
        return Some(Focus::Other);
    }
    if last != "plan approval" {
        return None;
    }
    let hints = all[frame.bottom + 1..].iter().rev().find(|row| !row.is_empty()).copied().unwrap_or_default();
    Some(if hints.contains("Tab:plan") { Focus::Prompt } else if hints.contains("Tab:prompt") { Focus::Plan } else { Focus::Other })
}

/// The review as chat's question: its two decisions, or words on what to change. The plan itself is in the conversation.
pub(super) fn question() -> Question {
    let choice = |id: &str, label: &str, detail: &str| Choice { id: id.into(), label: label.into(), detail: Some(detail.into()) };
    Question {
        id: "prompt".into(),
        header: "Plan".into(),
        text: "Build this plan? Or write what to change, and Grok plans again.".into(),
        options: vec![
            choice("approve", "Build it", "Grok leaves plan mode and starts"),
            choice("quit", "Drop the plan", "Grok leaves plan mode and builds nothing"),
        ],
        custom: true,
        ..Default::default()
    }
}

/// A key for the plan, or the one that gives the plan the keys first. None while neither is possible.
fn letter(letter: u8, focus: Focus, screen: &Screen) -> Option<Result<Vec<Input>, Error>> {
    match focus {
        Focus::Plan => Some(Ok(vec![Input::Raw(vec![letter])])),
        Focus::Prompt => Some(match boxed(screen)? {
            shown if shown.text.is_empty() => Ok(vec![key(Key::Tab)]),
            shown => Err(Error::other(backend::terminal_draft(AGENT, &shown.text))),
        }),
        Focus::Other => None,
    }
}

/// Gives the plan up; the turn goes on, so the walk that does it does too.
pub(super) fn leave(focus: Focus, screen: &Screen, settled: bool) -> Step {
    match letter(b'q', focus, screen) {
        _ if !settled => Step::Wait,
        Some(Ok(keys)) => Step::Keys(keys),
        Some(Err(refused)) => Step::Fail(refused),
        None => Step::Fail(unavailable(screen)),
    }
}

/// An answer on its way, a key per screen. A letter pressed again after the keys moved to the box would be text there, so
/// each goes once.
#[derive(Debug, Default)]
pub(super) struct Review {
    /// Who had the keys when the last one went.
    pressed: Option<Focus>,
    typed: Option<String>,
}

impl Review {
    pub(super) fn answer(&mut self, reply: &Reply, focus: Focus, screen: &Screen, settled: bool) -> Step {
        if self.pressed == Some(focus) {
            return if settled { Step::Fail(error("input", "Grok did not take the answer to its plan. Check it in Terminal.")) } else { Step::Wait };
        }
        let notes = match reply {
            Reply::Text(text) => {
                let text = text.text.trim();
                if text.is_empty() || text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                    return Step::Fail(error("invalid_input", "Grok's plan takes what to change as plain text."));
                }
                // A command would run there instead of going to Grok as what to change.
                super::super::literal(text)
            }
            Reply::Options(picks) if picks.indices == [0] => return self.press(b'a', focus, screen, settled),
            Reply::Options(picks) if picks.indices == [1] => return self.press(b'q', focus, screen, settled),
            Reply::Skip => return self.press(b'q', focus, screen, settled),
            _ => return Step::Fail(error("invalid_input", "Grok's plan does not take this answer.")),
        };
        match focus {
            Focus::Plan => {
                self.pressed = Some(focus);
                Step::Keys(vec![Input::Raw(b"s".to_vec())])
            }
            Focus::Prompt => match (boxed(screen), &self.typed) {
                (Some(shown), Some(typed)) if holds(&shown, typed) => Step::Submit(vec![key(Key::Enter)]),
                (_, Some(_)) if settled => Step::Fail(error("input", "Grok's prompt changed before the answer was sent. Check it in Terminal.")),
                (Some(shown), None) if shown.text.is_empty() => {
                    self.typed = Some(notes.clone());
                    Step::Keys(vec![Input::Paste(notes)])
                }
                (Some(shown), None) if settled => Step::Fail(Error::other(backend::terminal_draft(AGENT, &shown.text))),
                _ => Step::Wait,
            },
            Focus::Other if settled => Step::Fail(unavailable(screen)),
            Focus::Other => Step::Wait,
        }
    }

    fn press(&mut self, decision: u8, focus: Focus, screen: &Screen, settled: bool) -> Step {
        match letter(decision, focus, screen) {
            Some(Ok(keys)) if focus == Focus::Plan => Step::Submit(keys),
            Some(Ok(keys)) => {
                self.pressed = Some(focus);
                Step::Keys(keys)
            }
            Some(Err(refused)) if settled => Step::Fail(refused),
            None if settled => Step::Fail(unavailable(screen)),
            _ => Step::Wait,
        }
    }
}

#[cfg(test)]
#[path = "plan.test.rs"]
mod tests;
