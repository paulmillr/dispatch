//! Antigravity CLI 1.5.23's terminal UI read from its screen, as the Claude harness reads Claude Code's
//! (claude menu.rs): the composer frame at the bottom (a rule, the `> ` rows, a rule of the same width, the footer),
//! the approval and question menus that replace it (chat prompts, answered by a terminal selection), and the walk that types
//! a send, a stop or a menu answer one screen at a time. agy draws inline (no alternate screen): the conversation
//! scrolls above the composer and may hold anything, so every read anchors on the screen's last rows.
#[path = "models.rs"]
mod models;

use super::super::{
    backend,
    claude::menu::Goal,
    codex::native::menu::{Input, Menu, Screen, Step},
};
use messages::api::{
    ChatChoice as Choice, ChatInteraction as Interaction, ChatMode as Mode,
    ChatQuestion as Question,
};
use std::{cmp::Ordering, io::Error};
use term::Key;

fn terminal_draft(agent: &str, text: &str) -> Error {
    Error::other(backend::terminal_draft(agent, text))
}

/// The agent as refusals name it.
const AGENT: &str = "Antigravity";
/// Longest screen text read (claude menu::lines).
const LIMIT: usize = 65_536;
/// The footer's left side: idle, a turn running (also under every menu), messages queued while busy. An idle composer
/// holding text shows none of them; while a turn runs the other two stay beside text (1.6.1).
const IDLE: &str = "? for shortcuts";
const CANCEL: &str = "esc to cancel";
const QUEUED: &str = "Press up to edit queued messages";
/// The key row under every menu ('↑/↓ Navigate · tab Amend · …'; truncated, never wrapped, when narrow).
const NAVIGATE: &str = "↑/↓ Navigate";
/// alt+m: "send immediately" for a message typed while a turn runs (Enter queues it).
const IMMEDIATELY: &[u8] = b"\x1bm";
/// Claude's refusal when the question on screen is not the one answered (claude menu::Walk::choose).
const CHANGED: &str = "The question changed. Check the current question before answering.";

fn error(code: &'static str, message: &str) -> Error {
    Error::other(format!("{code}: {message}"))
}

/// The screen's rows without trailing blanks, or None for a screen too large to read.
fn lines(text: &str) -> Option<Vec<&str>> {
    (text.len() <= LIMIT).then(|| text.lines().map(str::trim_end).collect())
}

/// A row made only of '─': the composer's full-width rules, a menu's rule, the 60-column rule between turns.
fn rule(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c == '─')
}

/// A text without white space (a composer row may wrap anywhere).
fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}

/// Whether the composer holds `typed` as agy's stand-in for a large paste. agy 1.5.23 shows a paste of more than
/// 15 lines as '[Pasted text #1 +16 lines]' and one line of more than 1000 characters as
/// '[Pasted text #1 1001 chars]', and Return sends the text itself. The number counts the session's pastes; the
/// size is of the paste without the line ends that close it, so it tells this paste from another.
fn pasted(held: &str, typed: &str) -> bool {
    let Some((number, size)) = held
        .trim()
        .strip_prefix("[Pasted text #")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|rest| rest.split_once(' '))
    else {
        return false;
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let text = typed.trim_end_matches(['\n', '\r']);
    if let Some(lines) = size.strip_prefix('+').and_then(|s| s.strip_suffix(" lines")) {
        lines.parse() == Ok(text.split('\n').count())
    } else if let Some(chars) = size.strip_suffix(" chars") {
        chars.parse() == Ok(text.chars().count())
    } else {
        false
    }
}

/// The footer row: a known left side (possibly empty) and the model on the right ('Gemini 3.1 Pro · low'),
/// separated by the padding that right-aligns the model.
struct Footer<'a> {
    left: &'a str,
    model: &'a str,
}

fn footer(line: &str) -> Option<Footer<'_>> {
    let (left, model) = match line.rfind("  ") {
        Some(gap) => (line[..gap].trim(), line[gap..].trim()),
        None => (line.trim(), ""),
    };
    ["", IDLE, CANCEL, QUEUED]
        .contains(&left)
        .then_some(Footer { left, model })
}

/// The last non-empty row (the footer when agy owns the bottom of the screen).
fn last(all: &[&str]) -> Option<usize> {
    all.iter().rposition(|s| !s.is_empty())
}

/// The composer frame closest to the bottom: the last rule, the rule above it (same width; the narrower rule
/// between turns is no frame) and the rows between, the first starting with '>'. While background tasks or
/// subagents run, agy 1.6.1 draws their panel under the composer, sharing its bottom rule (the tasks'
/// '  ● [02:20:39] sleep 8 running' rows, then the subagents' '  ● Agent(…)' rows, newest first, then a rule of its
/// own): the composer is the frame above it, `bottom` its rule and `end` the panel's last rule.
struct Frame {
    top: usize,
    bottom: usize,
    end: usize,
    text: String,
}

/// A background task's row in that panel: a mark, then the time it started in brackets ('  ● [02:20:39] sleep 8
/// running'). That time and what follows it.
fn task(row: &str) -> Option<(&str, &str)> {
    let row = row.trim_start();
    let mut chars = row.char_indices();
    let (Some((_, mark)), Some((_, ' ')), Some((open, '['))) = (chars.next(), chars.next(), chars.next()) else { return None };
    let (time, rest) = row[open + 1..].split_once(']')?;
    (!mark.is_alphanumeric() && mark != '>' && super::clock(time)).then_some((time, rest.trim()))
}

fn task_row(row: &str) -> bool {
    task(row).is_some()
}

/// A subagent's row in that panel: a mark, then 'Agent(<type>: <role>) · <model>  <state> · <time>'
/// ('  ● Agent(research: Codebase Researcher) · Gemini 3.1 Pro  Working · 4s'; '… Blocked · Bash · 1s' while it
/// waits for an approval). Its type, as `invoke_subagent` named it.
fn agent_row(row: &str) -> Option<&str> {
    let row = row.trim_start();
    let mut chars = row.char_indices();
    let (Some((_, mark)), Some((_, ' ')), Some((at, _))) = (chars.next(), chars.next(), chars.next()) else { return None };
    if mark.is_alphanumeric() || mark == '>' {
        return None;
    }
    let inner = row[at..].strip_prefix("Agent(")?;
    let (kind, role) = inner.split_once(": ")?;
    (!kind.is_empty() && !kind.contains(char::is_whitespace) && role.contains(')')).then_some(kind)
}

fn frame(all: &[&str]) -> Option<Frame> {
    let end = all.iter().rposition(|s| rule(s))?;
    let mut bottom = end;
    let mut top = all[..bottom].iter().rposition(|s| rule(s))?;
    if all[top + 1..bottom].first().is_some_and(|row| task_row(row) || agent_row(row).is_some()) {
        bottom = top;
        top = all[..bottom].iter().rposition(|s| rule(s))?;
    }
    let rows = &all[top + 1..bottom];
    if all[top].chars().count() != all[bottom].chars().count() || !rows.first()?.starts_with('>') {
        return None;
    }
    let joined = rows.join(" ");
    let text = joined.strip_prefix('>').unwrap_or(&joined);
    Some(Frame {
        top,
        bottom,
        end,
        text: text.split_whitespace().collect::<Vec<_>>().join(" "),
    })
}

/// A spinner row above the composer while a turn runs ('⣟  Generating...', '⣯  Running command... 2s'); the
/// glyph cycles through the braille block.
fn spinner(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
        && chars.next().is_some_and(char::is_whitespace)
}

/// The composer as the screen shows it, when it is the active input (no menu, picker or panel open): its text
/// (rows joined, whitespace collapsed, "" when empty) and whether a turn runs and messages wait in agy's queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composer {
    pub text: String,
    pub busy: bool,
    pub queued: bool,
}

/// agy's own hint in an empty prompt, gray on screen, which plain rows do not tell from text: after shift+tab the mode
/// it chose, 'Plan mode: research & plan only (shift+tab to cycle)' (Accept-edits, Auto, Best-of-N and Plan in 1.6.1).
/// One row, cut with '...' a column before the edge of a narrow pane.
fn hint(rows: &[&str], width: usize) -> bool {
    let [row] = rows else { return false };
    let Some((name, _)) = row.strip_prefix("> ").and_then(|text| text.split_once(" mode: ")) else { return false };
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && !name.contains(' ')
        && (row.ends_with("(shift+tab to cycle)") || row.ends_with("...") && row.chars().count() + 1 >= width)
}

pub fn composer(screen: &Screen) -> Option<Composer> {
    let all = lines(&screen.text)?;
    let end = last(&all)?;
    let foot = footer(all[end])?;
    let frame = frame(&all[..end])?;
    if frame.end + 1 != end {
        return None;
    }
    // Above the frame while a turn runs: messages queued with Enter ('▸ … (alt+m to send immediately)'), then the
    // spinner.
    let mut above = all[..frame.top]
        .iter()
        .rev()
        .filter(|s| !s.is_empty())
        .peekable();
    let mut waiting = false;
    while above.next_if(|s| s.starts_with("▸ ")).is_some() {
        waiting = true;
    }
    let spinning = above.next().is_some_and(|s| spinner(s));
    let queued = foot.left == QUEUED || waiting;
    // The footer says it when it shows anything; a composer holding text hides it.
    let busy = match foot.left {
        CANCEL | QUEUED => true,
        IDLE => false,
        _ => spinning || waiting,
    };
    // The idle footer shows only under an empty prompt, whatever hint that prompt shows.
    let empty = foot.left == IDLE || hint(&all[frame.top + 1..frame.bottom], all[frame.top].chars().count());
    Some(Composer {
        text: if empty { String::new() } else { frame.text },
        busy,
        queued,
    })
}

/// The composer's text with the slash menu open under it (typing '/' opens it; 'enter Select · tab Complete'), or
/// the composer alone. Rows of the menu are commands ('> /add-dir   Add a directory…') and scroll marks.
fn slash(screen: &Screen) -> Option<String> {
    let all = lines(&screen.text)?;
    let end = last(&all)?;
    footer(all[end])?;
    let frame = frame(&all[..end])?;
    let below: Vec<&str> = all[frame.end + 1..end]
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some((hint, rows)) = below.split_last() {
        let command = |s: &&str| {
            s.strip_prefix("> ")
                .unwrap_or(s)
                .starts_with(['/', '↓', '↑'])
        };
        if !hint.starts_with(NAVIGATE) || !hint.contains("Complete") || !rows.iter().all(command) {
            return None;
        }
    }
    Some(frame.text)
}

/// 1-3 digits (claude menu::number).
fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())?
}

/// A menu row: '> 1. Yes, run command' (highlighted) or '  2. No, cancel'. A row that wraps continues on rows
/// without indentation (the 44-column capture), never on one of these.
fn option(line: &str) -> Option<(bool, u64, &str)> {
    let (selected, rest) = match (line.strip_prefix("> "), line.strip_prefix("  ")) {
        (Some(rest), _) => (true, rest),
        (_, Some(rest)) => (false, rest),
        _ => return None,
    };
    let (n, label) = rest.split_once(". ")?;
    let label = label.trim();
    (!label.is_empty()).then_some((selected, number(n.trim())?, label))
}

/// A menu agy shows in place of the composer: its heading ('Command', 'Create file', 'Question'), the request
/// rows under its rule, the numbered rows (labels with their wrapped rows joined) and the highlighted number.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Panel {
    title: String,
    detail: String,
    rows: Vec<(u64, String)>,
    selected: u64,
}

impl Panel {
    /// A permission menu's deny row ('No, cancel', 'No, deny creation'); agy's ask_question menu ('Question')
    /// has none, whatever its choices say.
    fn deny(&self) -> Option<usize> {
        if self.title == "Question" {
            return None;
        }
        self.rows
            .iter()
            .position(|(_, label)| label.starts_with("No"))
    }
    /// The rows in chat order: an approval's allow, then its deny (option 0 allows and option 1 denies,
    /// api::Interaction.approval), then its other rows as agy numbers them; any other menu as shown.
    fn choices(&self) -> Vec<&(u64, String)> {
        let mut rows: Vec<_> = self.rows.iter().collect();
        if let Some(deny) = self.deny().filter(|&deny| deny > 1) {
            let row = rows.remove(deny);
            rows.insert(1, row);
        }
        rows
    }
}

/// Bottom up: the footer, the key row, the numbered rows, the request rows, the menu's rule, its heading.
fn panel(text: &str) -> Option<Panel> {
    let all = lines(text)?;
    let end = last(&all)?;
    footer(all[end])?;
    let hint = end.checked_sub(1)?;
    if !all[hint].trim_start().starts_with(NAVIGATE) {
        return None;
    }
    let start = all[..hint].iter().rposition(|s| rule(s))?;
    let title = all[start.checked_sub(1)?].trim();
    if title.is_empty() || title.starts_with('>') {
        return None;
    }
    let body = &all[start + 1..hint];
    let first = body
        .iter()
        .position(|s| option(s).is_some_and(|(_, n, _)| n == 1))?;
    let mut rows: Vec<(u64, String)> = Vec::new();
    let mut selected = Vec::new();
    for line in &body[first..] {
        if let Some((marked, n, label)) = option(line) {
            if n != rows.len() as u64 + 1 {
                return None;
            }
            if marked {
                selected.push(n);
            }
            rows.push((n, label.into()));
        } else if !line.trim().is_empty() && !line.trim_start().starts_with(['↓', '↑']) {
            let (_, label) = rows.last_mut()?;
            label.push(' ');
            label.push_str(line.trim());
        }
    }
    let [selected] = selected[..] else {
        return None;
    };
    let mut detail: Vec<&str> = body[..first]
        .iter()
        .copied()
        .skip_while(|s| s.is_empty())
        .collect();
    while detail.last() == Some(&"") {
        detail.pop();
    }
    Some(Panel {
        title: title.into(),
        detail: detail.join("\n"),
        rows,
        selected,
    })
}

/// An approval or question menu agy shows (command, file creation or edit, ask_question) as a chat card answered
/// by a terminal selection (claude menu::prompt shape): id `prompt:<title>`, one question "prompt" whose text is the
/// request rows, option ids the menu's row numbers. A permission menu with a 'No…' row is an approval, its options
/// ordered allow, deny, then the rest (the app's approval card answers 0 or 1). ask_question's 'Write-in...' row
/// stays an ordinary option (custom: false): choosing it opens agy's own free-text field in Terminal.
pub fn prompt(screen: &Screen) -> Option<Interaction> {
    let panel = panel(&screen.text)?;
    Some(Interaction {
        key: None,
        turn: None,
        record: None,
        id: format!("prompt:{}", panel.title),
        approval: panel.deny().is_some(),
        blocking: true,
        questions: vec![Question {
            id: "prompt".into(),
            header: panel.title.clone(),
            text: panel.detail.clone(),
            secret: false,
            options: panel
                .choices()
                .into_iter()
                .map(|(number, label)| Choice {
                    id: number.to_string(),
                    label: label.clone(),
                    detail: None,
                })
                .collect(),
            multiple: false,
            custom: false,
            content: Vec::new(),
        }],
    })
}

/// One terminal's published prompt. Consecutive commands can have the same title and even
/// identical text. A decision belongs to one appearance, across highlight changes only.
#[derive(Default)]
pub(crate) struct ActivePrompt {
    serial: u64,
    shown: Option<Interaction>,
}

impl ActivePrompt {
    pub fn observe(&mut self, screen: &Screen) -> Option<Interaction> {
        let found = prompt(screen);
        if self.shown != found {
            self.serial += 1;
            self.shown = found;
        }
        let mut published = self.shown.clone()?;
        published.id = format!("prompt:agy-{}", self.serial);
        Some(published)
    }
}

/// The model named in the footer's right side ('Gemini 3.1 Pro · low' -> ("Gemini 3.1 Pro", Some("low"))),
/// right-aligned to the screen's widest row. The side is read from its end, since agy may put other parts before
/// the model ('… · Gemini 4 Neon · high'): the effort is the last part when it is one lowercase word (a model's
/// name is capitalized or has several), and the model is the part before it.
pub fn footer_model(screen: &Screen) -> Option<(String, Option<String>)> {
    let all = lines(&screen.text)?;
    let row = all[last(&all)?];
    let foot = footer(row).filter(|foot| !foot.model.is_empty())?;
    let width = all.iter().map(|s| s.chars().count()).max()?;
    if row.chars().count() != width {
        return None;
    }
    let mut parts = foot.model.rsplit(" · ").map(str::trim).skip_while(|part| status(part));
    let last = parts.next()?;
    let effort = !last.is_empty() && !last.chars().any(|c| c.is_whitespace() || c.is_uppercase());
    Some(match parts.next().filter(|model| effort && !model.is_empty()) {
        Some(model) => (model.into(), Some(last.into())),
        None => (last.into(), None),
    })
}

/// How many background tasks agy's footer says run ('1 task(s)'; 0 when it says none), read only while the composer is
/// the screen's input, where the footer is the composer's own (a menu's footer says other things).
pub fn footer_tasks(screen: &Screen) -> Option<usize> {
    footer_count(screen, &[" task(s)"])
}

/// The running background tasks as the panel under the composer lists them, newest first, where `footer_tasks` reads:
/// the time each started and its command as shown. agy lists the newest four ('↓ 3 more' under them), so there may be
/// fewer than the footer counts.
pub fn tasks(screen: &Screen) -> Option<Vec<(String, String)>> {
    footer_tasks(screen)?;
    let all = lines(&screen.text)?;
    let frame = frame(&all[..last(&all)?])?;
    let panel = all.get(frame.bottom + 1..frame.end).unwrap_or_default();
    Some(
        panel
            .iter()
            .filter_map(|row| task(row))
            .filter_map(|(time, rest)| Some((time.to_owned(), rest.strip_suffix("running")?.trim_end().to_owned())))
            .collect(),
    )
}

/// How many subagents agy's footer says run ('1 subagent', '2 subagents'; 0 when it says none), read as `footer_tasks`
/// is. A blocked one counts too ('⚑ 1 needs you' after them).
pub fn footer_agents(screen: &Screen) -> Option<usize> {
    footer_count(screen, &[" subagents", " subagent"])
}

fn footer_count(screen: &Screen, suffixes: &[&str]) -> Option<usize> {
    composer(screen)?;
    let all = lines(&screen.text)?;
    let foot = footer(all[last(&all)?])?;
    let count = |part: &str| suffixes.iter().find_map(|suffix| part.strip_suffix(suffix)?.parse().ok());
    Some(foot.model.split(" · ").map(str::trim).find_map(count).unwrap_or(0))
}

/// The running subagents' types, oldest first, where `footer_agents` reads: the panel's rows (agy lists the newest
/// first), as many as the footer counts; a panel cut short leaves the older ones as "agent".
pub fn subagents(screen: &Screen) -> Option<Vec<String>> {
    let count = footer_agents(screen)?;
    let all = lines(&screen.text)?;
    let frame = frame(&all[..last(&all)?])?;
    // No panel: the composer's rule is the last (`bottom == end`), and the range is empty.
    let panel = all.get(frame.bottom + 1..frame.end).unwrap_or_default();
    let mut kinds: Vec<String> = panel.iter().filter_map(|row| agent_row(row))
        .take(count).map(str::to_owned).collect();
    kinds.resize(count, "agent".into());
    kinds.reverse();
    Some(kinds)
}

/// What agy shows after the model and effort, read past from the end: a count ('1 task(s)'), a slash command
/// ('/tasks'), a flag ('⚑ 1 needs you') or a key hint ('alt+[ agents'). A model's name starts with a letter.
fn status(part: &str) -> bool {
    part.is_empty()
        || part.chars().next().is_some_and(|c| c == '/' || c.is_ascii_digit() || !c.is_alphanumeric())
        || ["alt+", "ctrl+", "shift+"].iter().any(|key| part.contains(key))
}

/// A terminal-menu walk for one Goal, one step per screen (claude menu::Walk): a send pastes into the empty
/// composer and submits once the composer shows it; a stop presses Escape on a running turn or an open menu; a
/// choice moves the highlight one row per screen, then Enter (Escape dismisses).
#[derive(Debug, Default)]
pub struct Walk {
    picker: models::Picker,
    /// Send: the literal typed into the composer.
    typed: Option<String>,
    /// Choose: the menu as first seen (its request and rows), so a different menu is never answered.
    menu: Option<(String, Vec<(u64, String)>)>,
    /// Choose: the highlighted row when the last arrow was sent, until agy redraws the highlight.
    moved: Option<u64>,
}

impl Walk {
    pub fn next(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        match goal {
            Goal::Send {
                text,
                mode,
                command,
            } => self.send(text.clone(), *mode, *command, screen, settled),
            Goal::Stop => stop(screen, settled),
            Goal::Models | Goal::Efforts { .. } | Goal::Select { .. } => self.model(goal, screen, settled),
        }
    }

    /// Paste (a command is typed: '/' opens agy's slash menu, which stays open under it) into the empty composer;
    /// submit once the composer holds exactly it. Enter queues a message while a turn runs (agy's own queue), so
    /// only a steer while busy is sent with alt+m.
    fn send(
        &mut self,
        literal: String,
        mode: Mode,
        command: bool,
        screen: &Screen,
        settled: bool,
    ) -> Step {
        let Some(typed) = &self.typed else {
            if literal.trim().is_empty() {
                return Step::Fail(error("invalid_input", "There is nothing to send."));
            }
            if literal
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
                || command && literal.contains('\n')
            {
                return Step::Fail(error(
                    "invalid_input",
                    "The message has characters Antigravity cannot take as typed input.",
                ));
            }
            return match composer(screen) {
                // The screen can still show the message just sent: text there is believed once it has stayed.
                Some(shown) if !shown.text.is_empty() && !settled => Step::Wait,
                // It is this very message, pasted and never submitted (its helper ended before the Return): only the
                // Return is missing, and pasting it again would send it twice over.
                Some(shown) if !command && !shown.busy && !shown.text.is_empty()
                    && (compact(&shown.text) == compact(&literal) || pasted(&shown.text, &literal)) => {
                    self.typed = Some(literal);
                    Step::Submit(vec![Input::Key(Key::Enter)])
                }
                Some(shown) if !shown.text.is_empty() => {
                    Step::Fail(terminal_draft(AGENT, &shown.text))
                }
                Some(_) => {
                    let input = if command {
                        Input::Raw(literal.as_bytes().to_vec())
                    } else {
                        Input::Paste(literal.clone())
                    };
                    self.typed = Some(literal);
                    Step::Keys(vec![input])
                }
                None if !settled => Step::Wait,
                None => match slash(screen) {
                    Some(held) if !held.is_empty() => Step::Fail(terminal_draft(AGENT, &held)),
                    _ => Step::Fail(unavailable(screen)),
                },
            };
        };
        let shown = composer(screen);
        let held = match &shown {
            Some(shown) => Some(shown.text.clone()),
            None if command => slash(screen),
            None => None,
        };
        match held {
            Some(held) if compact(&held) == compact(typed) || !command && pasted(&held, typed) => {
                let busy = shown.is_some_and(|shown| shown.busy);
                let key = if !command && mode == Mode::STEER && busy {
                    Input::Raw(IMMEDIATELY.to_vec())
                } else {
                    Input::Key(Key::Enter)
                };
                Step::Submit(vec![key])
            }
            // The paste still drawing, or a menu that came up meanwhile and may go again.
            _ if !settled => Step::Wait,
            _ => Step::Fail(error(
                "input",
                "Antigravity's prompt changed before the message was sent. Check it in Terminal.",
            )),
        }
    }

    /// codex/claude choose (c1654cc ChatCommands.chooseCommandOption :578-628): `choice` indexes the published
    /// options; Up/Down one row per screen toward its row, waiting for agy to redraw the highlight after each
    /// arrow, then Enter; None dismisses with Escape. A menu that left the screen or changed fails the walk.
    pub fn choose(
        &mut self,
        form: &Interaction,
        choice: Option<u32>,
        screen: &Screen,
        settled: bool,
    ) -> Step {
        let title = &form.questions[0].header;
        if prompt(screen).is_some_and(|shown| {
            shown.questions != form.questions || shown.approval != form.approval
        }) {
            return Step::Fail(error("question", CHANGED));
        }
        let Some(panel) = panel(&screen.text).filter(|panel| &panel.title == title) else {
            return if settled {
                Step::Fail(error("expired", "The prompt has ended"))
            } else {
                Step::Wait
            };
        };
        let shown = (panel.detail.clone(), panel.rows.clone());
        if *self.menu.get_or_insert_with(|| shown.clone()) != shown {
            return Step::Fail(error("question", CHANGED));
        }
        let Some(choice) = choice else {
            return Step::Submit(vec![Input::Key(Key::Escape)]);
        };
        let Some(&&(target, _)) = panel.choices().get(choice as usize) else {
            return Step::Fail(error("question", CHANGED));
        };
        if self.moved == Some(panel.selected) && !settled {
            return Step::Wait;
        }
        let key = match target.cmp(&panel.selected) {
            Ordering::Equal => return Step::Submit(vec![Input::Key(Key::Enter)]),
            Ordering::Greater => Key::Down,
            Ordering::Less => Key::Up,
        };
        self.moved = Some(panel.selected);
        Step::Keys(vec![Input::Key(key)])
    }
}

/// Escape interrupts a running turn and denies or skips an open menu (agy then interrupts the turn: 'Interrupted ·
/// What should Antigravity CLI do instead?'); an idle composer has nothing to stop.
fn stop(screen: &Screen, settled: bool) -> Step {
    if panel(&screen.text).is_some() {
        return Step::Submit(vec![Input::Key(Key::Escape)]);
    }
    match composer(screen) {
        Some(shown) if shown.busy => Step::Submit(vec![Input::Key(Key::Escape)]),
        Some(_) => Step::Done(Menu::default()),
        None if !settled => Step::Wait,
        None => Step::Fail(unavailable(screen)),
    }
}

/// The screen shows no composer that takes input: `not_ready`, a refusal of now, not of the message. A message queued
/// in Chat stays queued and goes once the prompt is back (agy ends a turn early while a long command runs, then starts
/// one by itself when it finishes: a queued message sent between them found no prompt, and Chat paused it for an edit).
fn unavailable(screen: &Screen) -> Error {
    if panel(&screen.text).is_some() {
        error(
            "not_ready",
            "Antigravity is waiting for an answer in Terminal. Answer it there or in Chat first.",
        )
    } else {
        error(
            "not_ready",
            "Antigravity's prompt is not showing. Close what is open in Terminal first.",
        )
    }
}

#[cfg(test)]
#[path = "screen.test.rs"]
mod tests;
