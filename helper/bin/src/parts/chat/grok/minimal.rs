//! Grok's minimal mode (`--minimal`, `/minimal`, `[ui] screen_mode`; 1.0.122 and 2.0.31). It draws no boxes and leaves the
//! conversation in the terminal's own scrollback, flush left. Only its last rows are live: what the turn does, one status
//! row, the prompt ('❯ …', its further rows indented by two), then either the row of facts ('Fixture One · 180 / 200k (0%) ·
//! ctrl+o transcript') or the list a command opens, and last a status line of the user's own. Cards are the full screen's.
//!
//! A reply can hold anything, a '❯' too. So the prompt counts only between the two rows that are always Grok's.
use super::{held, plan::Focus, rule, tokens, Composer, OWN_ROWS};

/// How the status row begins when nothing goes on ('minimal · /help', 'minimal · /fullscreen to go back · /help').
const IDLE: &str = "minimal · /";
/// What it begins with while a turn runs (a spinner, or the mark of a tool or a question), and for what runs without one.
const SPINNER: std::ops::RangeInclusive<char> = '\u{2801}'..='\u{28ff}';
const WATCHING: [char; 3] = ['○', '◎', '◉'];
/// The plan's own status row, and the hints under it while the plan has the keys or its prompt does.
const PLAN: [&str; 3] = ["Waiting for plan approval", "Plan ready for review", "No plan written yet"];
/// The foot of a list under the prompt.
const LIST: &str = "↑/↓ navigate";

/// The prompt and the rows around it.
pub(super) struct Bottom<'a> {
    /// The prompt's first row in the screen.
    pub top: usize,
    rows: Vec<&'a str>,
    /// The prompt is longer than its room, which shows some rows of it.
    cut: bool,
    status: &'a str,
    facts: Option<&'a str>,
    /// The list under the prompt, from its upper rule to above its foot.
    pub list: &'a [&'a str],
}

fn status(row: &str) -> bool {
    row.starts_with(IDLE) || working(row) || row.strip_prefix(WATCHING).is_some_and(|rest| rest.starts_with(' ')) || row.starts_with("◆ ") || row.starts_with("rendering transcript")
}

fn working(row: &str) -> bool {
    row.strip_prefix(|c| SPINNER.contains(&c) || c == '◆').is_some_and(|rest| rest.starts_with(' ')) && !row.contains("agent idle")
}

/// '180 / 200k (0%)'.
fn spent(part: &str) -> Option<(u32, u32)> {
    let (used, rest) = part.trim().split_once(" / ")?;
    let (window, share) = rest.split_once(' ')?;
    share.starts_with('(').then_some((tokens(used)?, tokens(window).filter(|window| *window > 0)?))
}

/// The row under the prompt: its facts, or that Ctrl+C has to come again, which shows for a moment in their place.
fn facts(row: &str) -> bool {
    let transcript = |part: &str| part == "/transcript" || part.trim_end_matches('…').len() > 3 && "ctrl+o transcript".starts_with(part.trim_end_matches('…'));
    row.split(" · ").skip(1).any(|part| spent(part).is_some() || transcript(part)) || row.starts_with("press ") && row.contains(" again to ")
}

/// The prompt that ends above the row `end`: its first row and the status above it.
fn prompt<'a>(all: &'a [&'a str], end: usize) -> Option<(usize, &'a str)> {
    let top = all[..end].iter().rposition(|row| *row == "❯" || row.starts_with("❯ "))?;
    let status = all[top.checked_sub(1)?];
    (self::status(status) && all[top + 1..end].iter().all(|row| row.is_empty() || row.starts_with("  "))).then_some((top, status))
}

pub(super) fn bottom<'a>(all: &'a [&'a str]) -> Option<Bottom<'a>> {
    let last = all.iter().rposition(|row| !row.is_empty())?;
    for at in (last.saturating_sub(OWN_ROWS)..=last).rev() {
        if facts(all[at]) {
            if let Some((top, status)) = prompt(all, at) {
                let (rows, cut) = held(&all[top..at]);
                return Some(Bottom { top, rows, cut, status, facts: Some(all[at]), list: &[] });
            }
        } else if all[at].trim_start().starts_with(LIST) {
            let from = all[..at].iter().rposition(|row| rule(row) && !row.starts_with(' '))?;
            let (top, status) = prompt(all, from)?;
            let (rows, cut) = held(&all[top..from]);
            return Some(Bottom { top, rows, cut, status, facts: None, list: &all[from..at] });
        }
    }
    None
}

impl Bottom<'_> {
    pub fn composer(&self) -> Composer {
        let joined = self.rows.join(" ");
        let text = joined.strip_prefix('❯').unwrap_or_default();
        Composer {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            cut: self.cut,
            busy: working(self.status),
            queued: self.parts().any(|part| part.strip_suffix(" queued").is_some_and(|count| count.parse::<u32>().is_ok())),
        }
    }
    fn parts(&self) -> impl Iterator<Item = &str> {
        self.facts.unwrap_or_default().split(" · ").map(str::trim)
    }
    pub fn context(&self) -> Option<(u32, u32)> {
        self.parts().find_map(spent)
    }
    /// The model with its effort, as the full screen's edge has it.
    pub fn model(&self) -> Option<&str> {
        self.parts().next().filter(|part| !part.is_empty() && spent(part).is_none() && !part.starts_with("press "))
    }
    /// The permission mode, by the full screen's names.
    pub fn mode(&self) -> Option<&'static str> {
        self.parts().nth(1).and_then(|part| [("always-approve", "always-approve"), ("auto", "auto-review"), ("plan", "plan")].into_iter().find(|(shown, _)| *shown == part)).map(|(_, mode)| mode)
    }
}

/// What Grok 2.0 says when it pauses a goal. A message or `/goal resume` sets it going again.
const PAUSED: &str = "Goal paused";

/// Whether a goal is at rest (`screen::halted`).
pub(super) fn halted(all: &[&str]) -> Option<bool> {
    let bottom = bottom(all)?;
    if working(bottom.status) {
        return Some(false);
    }
    // After the last message: what an older one came to says nothing.
    all[..bottom.top].iter().rev().take_while(|row| !row.starts_with("❯ ")).any(|row| row.starts_with(PAUSED)).then_some(true)
}

/// The review of a plan: who has the keys, and what its prompt holds. That prompt is one row without a mark.
pub(super) fn review(all: &[&str]) -> Option<(Focus, String)> {
    if bottom(all).is_some() {
        return None;
    }
    let last = all.iter().rposition(|row| !row.is_empty())?;
    let head = (last.saturating_sub(OWN_ROWS + 2)..=last).rev().find(|&at| PLAN.contains(&all[at]))?;
    let hints = all.get(head + 1)?;
    if head.checked_sub(1).is_none_or(|at| !status(all[at])) {
        return None;
    }
    let has = |key: &str| hints.split(" · ").any(|hint| hint.starts_with(key));
    if has("a approve") && has("q ") {
        return Some((Focus::Plan, String::new()));
    }
    if !has("tab plan") || !has("esc back") {
        return Some((Focus::Other, String::new())).filter(|_| has("esc cancel"));
    }
    // Without text the hints do not offer to send any, and a row there is the user's status line.
    let text = if has("enter request changes") { all.get(head + 2).copied().unwrap_or_default() } else { "" };
    Some((Focus::Prompt, text.split_whitespace().collect::<Vec<_>>().join(" ")))
}

/// Whether the screen is minimal mode's: its prompt, its plan or a card at the left edge, where the full screen has none.
pub(super) fn drawn(all: &[&str]) -> bool {
    bottom(all).is_some() || review(all).is_some() || all.iter().rfind(|row| row.trim_start().starts_with('┃')).is_some_and(|row| row.starts_with('┃'))
}

#[cfg(test)]
#[path = "minimal.test.rs"]
mod tests;
