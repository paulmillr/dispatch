//! Grok Build's terminal UI read from its screen (1.0.122 and 2.0.31): the prompt's box at the bottom, the approval and question
//! cards that replace it and the review of a plan above it (chat prompts, answered with the keys a person would press),
//! which conversation is shown, and the walk that types a send, a stop, an answer or a model choice one screen at a time.
//!
//! Grok draws on the whole screen: the conversation is above the box and may hold anything, so every read anchors on the
//! screen's last rows. What a wrong read would do here: a text pasted while a card is open is lost and the Return after it
//! approves the card's selected row; the dashboard's box, which looks like the prompt's, starts a new agent; the box under
//! a plan sends its text as what to change; Ctrl+C in an idle prompt is half of quitting.
#[path = "minimal.rs"]
mod minimal;
#[path = "models.rs"]
mod models;
#[path = "plan.rs"]
mod plan;

use super::super::{
    backend,
    claude::menu::Goal,
    codex::native::menu::{Input, Menu, Screen, Step},
};
use super::Conversation;
use messages::api::{ChatChoice as Choice, ChatInteraction as Interaction, ChatMode as Mode, ChatQuestion as Question, ChatReply as Reply};
use std::io::Error;
use term::Key;

/// The agent as refusals name it.
const AGENT: &str = "Grok";
/// Longest screen text read (claude menu::lines).
const LIMIT: usize = 65_536;
/// The footer hints while a turn runs, and at the end of the status row above the box.
const CANCEL: &str = "Ctrl+c:cancel";
const STOP: &str = "[stop]";
/// Over an empty prompt while messages wait in Grok's own queue until the turn ends. Not there with Grok's own setting
/// `follow_up_behavior = "steer"`: it then takes the message into the running turn by itself.
const QUEUED: &str = "Enter to send now";
/// 2.0 says it in the hints under its list of waiting messages ('▾ Queued 1') instead.
const SEND: &str = "Enter:send now";
/// What 2.0's hints end with.
const UNIFIED: &str = "[unified]";
/// Goal commands that are to end the goal's work. Grok keeps them, as every command, until the turn ends.
const PAUSE: &str = "/goal pause";
const CLEAR: &str = "/goal clear";
/// The bar at the right edge of a prompt longer than its room, whole blocks and parts of one at its ends.
const BAR: std::ops::RangeInclusive<char> = '▀'..='█';
/// Most rows of a status line of the user's own (`[ui.status_line]`, off unless set), and what the hints under it have one of.
const OWN_ROWS: usize = 5;
const HINTS: [&str; 5] = ["Shift+Tab:", "Ctrl+", "Enter:", "Tab/→:", UNIFIED];
/// What the dashboard's first row and its box say; the box is otherwise drawn as the prompt's.
const DASHBOARD: [&str; 2] = ["+ New Agent", "Dispatch a new agent"];
const CTRL_C: &[u8] = b"\x03";
const CHANGED: &str = "The question changed. Check the current question before answering.";

fn error(code: &'static str, message: &str) -> Error {
    Error::other(format!("{code}: {message}"))
}

/// The screen's rows without trailing blanks, or None for a screen too large to read.
fn lines(text: &str) -> Option<Vec<&str>> {
    (text.len() <= LIMIT).then(|| text.lines().map(str::trim_end).collect())
}

/// A text without white space (a row may wrap anywhere).
fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}

/// A box's top or bottom edge: its corners, a line, and at most one label in it ('╰──── Fixture One · plan ─╯'). A
/// window drawn over the box breaks the edge.
fn edge(row: &str, corners: [char; 2]) -> Option<&str> {
    let inner = row.trim_start().strip_prefix(corners[0])?.strip_suffix(corners[1])?;
    let label = inner.trim_matches('─').trim();
    (inner.contains('─') && !label.contains(['─', '│', '┌', '┐', '└', '┘', '╭', '╮', '╰', '╯'])).then_some(label)
}

/// Whether a row is Grok's hints.
fn hinted(row: &str) -> bool {
    HINTS.iter().any(|words| row.contains(words))
}

/// The prompt's box: its edges' rows, the rows of text in it and the label of its lower edge (model and mode).
struct Frame<'a> {
    top: usize,
    bottom: usize,
    rows: Vec<&'a str>,
    label: &'a str,
}

fn frame<'a>(all: &[&'a str]) -> Option<Frame<'a>> {
    let bottom = all.iter().rposition(|row| edge(row, ['╰', '╯']).is_some())?;
    // Under it only the row of hints, or nothing on a small screen; between the two a status line of the user's own.
    let below = all[bottom + 1..].iter().filter(|row| !row.is_empty()).collect::<Vec<_>>();
    if let [own @ .., hints] = &below[..]
        && !own.is_empty()
        && (own.len() > OWN_ROWS || own.iter().any(|row| row.trim_start().starts_with('┃')) || !hinted(hints))
    {
        return None;
    }
    let top = all[..bottom].iter().rposition(|row| edge(row, ['╭', '╮']).is_some())?;
    let indent = |row: &str| row.len() - row.trim_start().len();
    if indent(all[top]) != indent(all[bottom]) || all[top].chars().count() != all[bottom].chars().count() {
        return None;
    }
    let rows = all[top + 1..bottom].iter().map(|row| row.trim_start().strip_prefix('│')?.strip_suffix('│')).collect::<Option<Vec<_>>>()?;
    Some(Frame { top, bottom, rows, label: edge(all[bottom], ['╰', '╯'])? })
}

/// A prompt's rows without the bar, and whether it has one. Its first row has the mark even where that is no beginning.
fn held<'a>(rows: &[&'a str]) -> (Vec<&'a str>, bool) {
    let bar = |c: char| BAR.contains(&c);
    let edge = rows.iter().filter(|row| row.ends_with(bar)).map(|row| row.chars().count()).max().unwrap_or(0);
    let barred = |row: &str| row.ends_with(bar) && row.chars().count() == edge;
    let cut = rows.len() > 2 && rows.iter().any(|row| barred(row)) && rows.iter().all(|row| barred(row) || row.chars().count() < edge);
    (rows.iter().map(|row| if cut && barred(row) { row.trim_end_matches(bar).trim_end() } else { row }).collect(), cut)
}

/// The prompt, when it is what takes the keys: no card, picker, dashboard or window over it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composer {
    /// Its text, rows joined and white space collapsed; "" when empty.
    pub text: String,
    /// Its text is longer than the box, which shows some rows of it.
    pub cut: bool,
    pub busy: bool,
    /// Messages wait in Grok's own queue.
    pub queued: bool,
}

pub fn composer(screen: &Screen) -> Option<Composer> {
    plan::focus(screen).is_none().then(|| boxed(screen)).flatten()
}

/// What the box at the bottom holds, whatever its text is for; in minimal mode what stands in its place.
fn boxed(screen: &Screen) -> Option<Composer> {
    let all = lines(&screen.text)?;
    if let Some(bottom) = minimal::bottom(&all) {
        return Some(bottom.composer());
    }
    if let Some((_, text)) = minimal::review(&all) {
        // One row of it shows, its end where it is longer.
        return Some(Composer { cut: !text.is_empty(), text, ..Default::default() });
    }
    let frame = frame(&all)?;
    if all.iter().any(|row| DASHBOARD.iter().any(|words| row.trim_start_matches([' ', '▏', '│', '❯']).starts_with(words))) {
        return None;
    }
    let (rows, cut) = held(&frame.rows.iter().map(|row| row.trim_end()).collect::<Vec<_>>());
    let first = rows.iter().position(|row| row.trim_start().starts_with('❯'));
    if first.is_some_and(|first| first > 0) {
        return None;
    }
    let joined = rows.join(" ");
    let text = if first.is_some() { joined.trim_start().strip_prefix('❯').unwrap_or_default() } else { &joined };
    let hints = all[frame.bottom + 1..].iter().rev().find(|row| !row.is_empty()).copied().unwrap_or_default();
    // Above the box: short words at the right edge (a toast, the queue's hint), then the status row.
    let width = all[frame.bottom].chars().count();
    let above = || all[..frame.top].iter().rev().filter(|row| !row.is_empty());
    let aside = |row: &&&str| row.len() - row.trim_start().len() > width / 3;
    // 2.0 lists waiting messages, tasks and subagents between the two, each list under a row of its own ('▾ Tasks 1').
    let lists = above().take(40).enumerate().filter(|(_, row)| row.trim_start().starts_with("▾ ")).map(|(at, _)| at).last().filter(|_| hints.ends_with(UNIFIED));
    let status = || above().skip(lists.map_or(0, |at| at + 1)).find(|row| !aside(row));
    let queued = lists.is_some() && hints.contains(SEND) && above().take(40).any(|row| row.trim_start().starts_with("▾ Queued "));
    Some(Composer {
        text: text.split_whitespace().collect::<Vec<_>>().join(" "),
        cut: cut || first.is_none(),
        busy: hints.contains(CANCEL) || status().is_some_and(|row| row.ends_with(STOP)),
        queued: queued || above().take_while(aside).any(|row| row.contains(QUEUED)),
    })
}

/// '180', '1.3k' or '1M' tokens.
fn tokens(word: &str) -> Option<u32> {
    let (number, unit) = match word.as_bytes().last()? {
        b'k' => (&word[..word.len() - 1], 1e3),
        b'M' => (&word[..word.len() - 1], 1e6),
        _ => (word, 1.0),
    };
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
        return None;
    }
    number.parse::<f64>().ok().map(|number| (number * unit).round()).filter(|tokens| *tokens <= f64::from(u32::MAX)).map(|tokens| tokens as u32)
}

/// Whether the goal is being worked on, from the first row: its state then has a spinner ('[ ⸬ Goal: Executing]'), else
/// none ('[Goal: Paused]'). None without a goal, or where the row has no room for it.
/// Minimal mode does not show it.
fn pursued(screen: &Screen) -> Option<bool> {
    let all = lines(&screen.text).filter(|all| !minimal::drawn(all))?;
    let (before, _) = all.iter().find(|row| !row.is_empty())?.rsplit_once("Goal: ")?;
    Some(!before.rsplit_once('[')?.1.trim().is_empty())
}

/// Whether 2.0's goal is at rest: its hints offer the command that would change that. None where they offer neither.
pub fn rests(screen: &Screen) -> Option<bool> {
    let all = lines(&screen.text)?;
    let hints = all.iter().rev().find(|row| !row.is_empty()).filter(|row| row.ends_with(UNIFIED))?;
    if hints.contains("/goal resume:") { Some(true) } else { hints.contains("/goal pause:").then_some(false) }
}

/// Whether 2.0's goal is at rest as minimal mode tells it, which has no such hints: any turn there is the goal's or sets it
/// going again, and Grok says when it paused it. None where nothing says so.
pub fn halted(screen: &Screen) -> Option<bool> {
    minimal::halted(&lines(&screen.text)?)
}

/// The conversation's tokens and its model's window, from the first row ('… │ 1.3k / 200k │ [Dashboard]').
pub fn context(screen: &Screen) -> Option<(u32, u32)> {
    let all = lines(&screen.text)?;
    if minimal::drawn(&all) {
        return minimal::bottom(&all)?.context();
    }
    let words = all.iter().find(|row| !row.is_empty())?.split_whitespace().collect::<Vec<_>>();
    words.windows(3).rev().find_map(|part| match part {
        [used, "/", window] => Some((tokens(used)?, tokens(window).filter(|window| *window > 0)?)),
        _ => None,
    })
}

/// Whether the prompt holds `typed`: whole, as the rows of it the box has room for, or as Grok's stand-in for a paste of
/// several lines ('[Pasted: 30 lines]'), whose number is this text's.
fn holds(shown: &Composer, typed: &str) -> bool {
    let (held, whole) = (compact(&shown.text), compact(typed));
    let pasted = shown.text.strip_prefix("[Pasted: ").and_then(|rest| rest.strip_suffix(" lines]"))
        .and_then(|lines| lines.parse::<usize>().ok());
    if pasted.is_some_and(|lines| lines == typed.trim_end_matches(['\n', '\r']).split('\n').count()) {
        return true;
    }
    held == whole || shown.cut && !held.is_empty() && whole.contains(&held)
}

/// The permission mode in the prompt's lower edge ('Fixture One · always-approve'); None for Grok's ordinary one, which asks.
pub fn mode(screen: &Screen) -> Option<String> {
    composer(screen)?;
    let all = lines(&screen.text)?;
    if let Some(bottom) = minimal::bottom(&all) {
        return bottom.mode().map(str::to_owned);
    }
    let parts = frame(&all)?.label.split(" · ").skip(1).map(str::trim).collect::<Vec<_>>();
    ["always-approve", "auto-review", "plan"].into_iter().find(|mode| parts.contains(mode)).map(str::to_owned)
}

/// The model in the prompt's lower edge ('Fixture Deep (medium) · plan') and its effort; what follows is the permission mode.
pub fn model(screen: &Screen) -> Option<(String, Option<String>)> {
    composer(screen)?;
    let all = lines(&screen.text)?;
    if let Some(bottom) = minimal::bottom(&all) {
        return bottom.model().map(models::named);
    }
    let part = frame(&all)?.label.split(" · ").next()?.trim();
    (!part.is_empty()).then(|| models::named(part))
}

/// Which of a process's open conversations the screen shows, when it proves one of them: the line a new one or a fork
/// begins with names its id; one opened from the dashboard has its name in the first row, beside its place among them
/// ('‹ 2/3 ›'); and the newest message typed is on the screen however long its answer is, as Grok keeps it at the top. More
/// than one that fits proves none.
pub fn shown(screen: &Screen, open: &[Conversation]) -> Option<usize> {
    composer(screen).is_some().then_some(()).or_else(|| prompt(screen).map(|_| ()))?;
    let all = lines(&screen.text)?;
    let only = |fits: &dyn Fn(&Conversation) -> bool| {
        let mut found = open.iter().enumerate().filter(|(_, conversation)| fits(conversation)).map(|(index, _)| index);
        found.next().filter(|_| found.next().is_none())
    };
    if minimal::drawn(&all) {
        // All of them are in one scrollback, each from the line that names it or from its messages on: the last one counts.
        let end = minimal::bottom(&all).map_or(all.len(), |bottom| bottom.top);
        return all[..end].iter().rev().find_map(|row| {
            let named = row.strip_prefix("Session ").and_then(|rest| rest.split([' ', ',']).next()).filter(|id| super::super::hooks::uuid(id));
            named.map(|id| only(&|conversation| conversation.session == id)).or_else(|| row.strip_prefix("❯ ").map(|text| said(text, &only)))
        })?;
    }
    let header = all.iter().find(|row| !row.is_empty())?;
    if let Some((name, _)) = header.split_once(" │ ").filter(|_| header.contains('‹') && header.contains('›')) {
        return only(&|conversation| conversation.title.as_deref() == Some(name.trim()));
    }
    // The last message on the screen: '❯ text … 10:36 AM', cut or wrapped at the pane's width.
    let end = frame(&all).map_or(all.len(), |frame| frame.top);
    let last = all[..end].iter().rev().find_map(|row| row.trim_start().strip_prefix("❯ "));
    let Some(last) = last else {
        let id = all[..end].iter().rev().find_map(|row| row.trim_start().strip_prefix("Session ")?.split([' ', ',']).next())?;
        return only(&|conversation| conversation.session == id);
    };
    said(last.rsplit_once("  ").filter(|(_, time)| clock(time)).map_or(last, |(text, _)| text), &only)
}

/// The conversation whose newest message is the one that shows as `text`, cut or wrapped.
fn said(text: &str, only: &dyn Fn(&dyn Fn(&Conversation) -> bool) -> Option<usize>) -> Option<usize> {
    let said = compact(text.trim_end_matches('…'));
    only(&|conversation| conversation.prompt.as_deref().is_some_and(|prompt| {
        let prompt = compact(prompt);
        // A goal's turns are logged with the goal, whichever command of it began them.
        let goal = [&prompt, &said].iter().all(|text| text.starts_with("/goal"));
        !said.is_empty() && (goal || prompt == said || said.chars().count() >= 12 && prompt.starts_with(&said))
    }))
}

/// A list's upper or lower rule, with the number of its rows at the end where it has more than it shows.
fn rule(row: &str) -> bool {
    let row = row.trim();
    row.starts_with("──") && row.trim_matches('─').chars().all(|c| c.is_ascii_digit())
}

/// '10:36 AM' or '22:36'.
fn clock(text: &str) -> bool {
    let time = text.trim().trim_end_matches(" AM").trim_end_matches(" PM");
    time.split_once(':').is_some_and(|(hours, minutes)| {
        [hours, minutes].iter().all(|part| (1..=2).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// A row of a card: its key as drawn ("" for none), whether it is the selected one, whether it is ticked (a question with
/// several answers; None for one with one), and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    key: String,
    selected: bool,
    ticked: Option<bool>,
    label: String,
}

fn option(row: &str) -> Option<Row> {
    let row = row.trim_start();
    let (key, rest) = if row.starts_with(['(', '[']) { ("", row) } else { row.split_once(' ')? };
    let marks = [("(●)", true, None), ("(○)", false, None), ("[x]", false, Some(true)), ("[ ]", false, Some(false))];
    let (selected, ticked, label) = marks.into_iter().find_map(|(mark, selected, ticked)| Some((selected, ticked, rest.strip_prefix(mark)?)))?;
    (key.len() <= 1 && key.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| Row { key: key.into(), selected, ticked, label: label.trim().into() })
}

/// The choice that ends every question from then on, in later sessions too: Grok saves it. The apps know it by this id, and
/// ask once more before they send it.
pub const ALWAYS: &str = "always-approve";

/// The row that takes an answer of one's own.
const OWN: &str = "z";

/// A card Grok shows in the prompt's place: an approval ('›' before its title) or a question.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
    approval: bool,
    detail: String,
    rows: Vec<Row>,
}

impl Card {
    /// The rows chat offers, in its order: an approval's allow and deny, then its others. A question's own-words row is the
    /// card's text field.
    fn offered(&self) -> Vec<usize> {
        let all = 0..self.rows.len();
        if !self.approval {
            return all.filter(|&at| self.rows[at].key != OWN).collect();
        }
        let label = |at: usize| self.rows[at].label.as_str();
        let broad = |at: usize| ["don't ask again", "always", "session"].iter().any(|words| label(at).contains(words));
        let allow = all.clone().find(|&at| label(at).starts_with("Yes") && !broad(at));
        let deny = all.clone().find(|&at| label(at).starts_with("No,") || label(at) == "No");
        let first = [allow, deny].into_iter().flatten().collect::<Vec<_>>();
        let rest = all.filter(|at| !first.contains(at)).collect::<Vec<_>>();
        first.into_iter().chain(rest).collect()
    }
    /// Whether its first two offered rows allow once and deny: what chat's approval card answers with 0 and 1.
    fn decides(&self) -> bool {
        let label = |at: Option<&usize>| at.map_or("", |&at| self.rows[at].label.as_str());
        let offered = self.offered();
        self.approval && label(offered.first()).starts_with("Yes") && label(offered.get(1)).starts_with("No")
    }
}

/// The rows of the card at the screen's bottom, each behind its bar ('┃'), and the row of hints under it. Minimal mode has no
/// hints, and no bar before the text field while one types in it.
fn bars<'a>(all: &[&'a str]) -> Option<(Vec<&'a str>, &'a str)> {
    let bar = |row: &&str| row.trim_start().starts_with('┃');
    let end = all.iter().rposition(|row| bar(row))?;
    let flush = all[end].starts_with('┃');
    // A card takes the prompt's place: with one below, it is the words of a reply.
    if flush && minimal::bottom(all).is_some() {
        return None;
    }
    let field = all.get(end + 1).is_some_and(|row| flush && option(row).is_some_and(|row| row.key == OWN));
    let start = all[..=end].iter().rposition(|row| !bar(row)).map_or(0, |before| before + 1);
    let end = end + usize::from(field);
    let below = all[end + 1..].iter().filter(|row| !row.is_empty()).copied().collect::<Vec<_>>();
    // A status line of the user's own can stand above the hints.
    let room = if flush { OWN_ROWS } else if below.last().is_some_and(|row| hinted(row)) { OWN_ROWS + 1 } else { 1 };
    if below.len() > room {
        return None;
    }
    let rows = all[start..=end].iter().map(|row| row.trim_start().trim_start_matches('┃').trim_end()).collect();
    Some((rows, below.last().copied().filter(|_| !flush).unwrap_or_default()))
}

fn card(text: &str) -> Option<Card> {
    let all = lines(text)?;
    let (rows, _) = bars(&all)?;
    let first = rows.iter().position(|row| option(row).is_some())?;
    let head = rows[..first].iter().filter(|row| !row.trim().is_empty()).copied().collect::<Vec<_>>();
    let approval = head.iter().take(2).any(|row| row.trim_start().starts_with('›'));
    // A question's foot names its keys; a rewind's card and others have none and are no question of the agent's.
    // In minimal mode it has no foot either; its text field tells.
    let foot = rows[first..].iter().any(|row| row.contains("navigate ·") || option(row).is_some_and(|row| row.key == OWN));
    if !approval && !foot {
        return None;
    }
    let mut options = Vec::<Row>::new();
    for row in &rows[first..] {
        if let Some(row) = option(row) {
            options.push(row);
        } else if row.contains("navigate ·") {
            break;
        } else if let Some(last) = options.last_mut().filter(|_| !row.trim().is_empty()) {
            last.label = format!("{} {}", last.label, row.trim());
        }
    }
    let hint = |row: &str| ["narrow scope", "edit pattern", "widen scope"].iter().any(|words| row.contains(words));
    let detail = head.iter().filter(|row| !hint(row)).map(|row| {
        let row = row.trim();
        // A command's rows have a bar of their own; where one wraps, the next begins with another.
        row.strip_prefix(['›', '│', '┆']).unwrap_or(row).trim_end_matches('·').trim()
    }).collect::<Vec<_>>().join("\n");
    (!detail.is_empty()).then_some(Card { approval, detail, rows: options })
}

/// What a question's row says: its label, and after the gap that lines them up its description.
fn choice(row: &Row, at: usize) -> Choice {
    let (label, detail) = row.label.split_once("  ").map_or((row.label.as_str(), None), |(label, detail)| (label, Some(detail.trim().to_owned())));
    let id = if row.label.contains("don't ask again for anything") { ALWAYS.into() } else { at.to_string() };
    Choice { id, label: label.trim().into(), detail }
}

/// The approval or question Grok shows as a chat card: one question "prompt" whose text is what the card asks. Several
/// questions come one card after the other, as in Grok.
pub fn prompt(screen: &Screen) -> Option<Interaction> {
    if plan::focus(screen).is_some() {
        return Some(Interaction { id: "prompt".into(), blocking: true, questions: vec![plan::question()], ..Default::default() });
    }
    let card = card(&screen.text)?;
    let offered = card.offered();
    (!offered.is_empty()).then(|| Interaction {
        key: None,
        turn: None,
        record: None,
        id: "prompt".into(),
        approval: card.decides(),
        blocking: true,
        questions: vec![Question {
            id: "prompt".into(),
            header: if card.approval { "Allow Grok to do this?" } else { "Question" }.into(),
            text: card.detail.clone(),
            secret: false,
            options: offered.iter().map(|&at| choice(&card.rows[at], at)).collect(),
            multiple: card.rows.iter().any(|row| row.ticked.is_some()),
            custom: !card.approval && card.rows.iter().any(|row| row.key == OWN),
            content: Vec::new(),
        }],
    })
}

/// The prompt one terminal shows. Two commands in a row can ask in the same words: a decision is for one appearance, and
/// moving the selection or ticking a row makes no other (`Interaction` says neither).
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
        published.id = format!("prompt:grok-{}", self.serial);
        Some(published)
    }
}

/// What a walk in minimal mode has to be told: the full screen shows it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// It is a 2.0.
    pub unified: bool,
    /// A turn that runs is the goal's.
    pub pursuing: bool,
}

/// A walk for one goal, one step per screen.
#[derive(Debug, Default)]
pub struct Walk {
    pub facts: Facts,
    picker: models::Picker,
    review: plan::Review,
    /// The text pasted into the prompt.
    typed: Option<String>,
    /// A steer: its Return put it in Grok's queue, and the next one sends it.
    queued: bool,
    /// A goal's pause or end: its work was stopped.
    halted: bool,
    /// An answer: the card as first seen, so that another is never answered.
    card: Option<(String, Vec<String>)>,
    /// An answer: the card's rows when the last key went, until Grok draws what it did.
    moved: Option<Vec<Row>>,
    /// An answer of one's own: its text went into the card's field.
    written: bool,
}

fn key(key: Key) -> Input {
    Input::Key(key)
}

impl Walk {
    pub fn next(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        match goal {
            Goal::Send { text, mode, command } => self.send(text, *mode, *command, screen, settled),
            Goal::Stop => stop(screen, settled),
            Goal::Models | Goal::Efforts { .. } | Goal::Select { .. } => self.model(goal, screen, settled),
        }
    }

    /// Pastes into the empty prompt, and presses Return once the prompt holds exactly that. While a turn runs Return only
    /// queues the message. A steer's second Return, on the emptied prompt, has Grok stop its turn and take it at once; with
    /// Grok's own setting to steer there is none, as Grok takes the message into the turn. 1.x's minimal mode does not tell
    /// that setting, and the Return would end the turn: there is none, and the message goes where the setting puts it. A goal's pause or end would wait
    /// for the goal's work to be done: that is stopped first, which pauses the goal by itself.
    fn send(&mut self, text: &str, mode: Mode, command: bool, screen: &Screen, settled: bool) -> Step {
        let shown = composer(screen);
        let minimal = lines(&screen.text).is_some_and(|all| minimal::drawn(&all));
        if self.queued {
            return match shown {
                Some(shown) if shown.text.is_empty() && shown.queued && !(minimal && !self.facts.unified) => Step::Submit(vec![key(Key::Enter)]),
                // Its turn came by itself, or it is in the queue and goes next.
                _ if settled => Step::Done(Menu::default()),
                _ => Step::Wait,
            };
        }
        let Some(typed) = &self.typed else {
            if text.trim().is_empty() {
                return Step::Fail(error("invalid_input", "There is nothing to send."));
            }
            if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') || command && text.contains('\n') {
                return Step::Fail(error("invalid_input", "The message has characters Grok cannot take as typed input."));
            }
            let pursued = if minimal { shown.as_ref().map(|shown| shown.busy && self.facts.pursuing) } else { pursued(screen) };
            let unified = if minimal { self.facts.unified } else { lines(&screen.text).is_some_and(|all| all.iter().rev().find(|row| !row.is_empty()).is_some_and(|row| row.ends_with(UNIFIED))) };
            if command && text.trim() == CLEAR && unified {
                return Step::Fail(error("unsupported", "Grok 2.0 cannot clear a goal. Pause it, or tell Grok to finish it."));
            }
            return match shown {
                Some(shown) if command && [PAUSE, CLEAR].contains(&text.trim()) && shown.text.is_empty() && shown.busy && pursued == Some(true) && !self.halted => {
                    self.halted = true;
                    Step::Keys(vec![Input::Raw(CTRL_C.to_vec())])
                }
                Some(shown) if self.halted && shown.busy && !settled => Step::Wait,
                Some(shown) if self.halted && !shown.busy && text.trim() == PAUSE && pursued == Some(false) => Step::Done(Menu::default()),
                // The screen can still show the message just sent: text there is believed once it has stayed.
                Some(shown) if !shown.text.is_empty() && !settled => Step::Wait,
                // This very message, pasted and never submitted (its helper ended before the Return).
                Some(shown) if !command && !shown.busy && !shown.cut && !shown.text.is_empty() && holds(&shown, text) => {
                    self.typed = Some(text.into());
                    Step::Submit(vec![key(Key::Enter)])
                }
                Some(shown) if !shown.text.is_empty() => Step::Fail(Error::other(backend::terminal_draft(AGENT, &shown.text))),
                Some(_) => {
                    self.typed = Some(text.into());
                    Step::Keys(vec![Input::Paste(text.into())])
                }
                None if !settled => Step::Wait,
                None => Step::Fail(unavailable(screen)),
            };
        };
        match shown {
            Some(shown) if holds(&shown, typed) => {
                if mode == Mode::STEER && shown.busy && !command {
                    self.queued = true;
                    return Step::Keys(vec![key(Key::Enter)]);
                }
                Step::Submit(vec![key(Key::Enter)])
            }
            // The paste still drawing, or a card that came up meanwhile and may go again.
            _ if !settled => Step::Wait,
            _ => Step::Fail(error("input", "Grok's prompt changed before the message was sent. Check it in Terminal.")),
        }
    }

    /// Answers the card `form` was made from, a key per screen: the selection moves to the chosen row and Return takes it;
    /// of several answers each row is ticked first; one's own words go into the card's field. `Skip` turns an approval
    /// down and dismisses a question, after which Grok goes on without an answer.
    pub fn answer(&mut self, form: &Interaction, reply: &Reply, screen: &Screen, settled: bool) -> Step {
        let changed = || Step::Fail(error("question", CHANGED));
        if let Some(focus) = plan::focus(screen) {
            return if form.questions == [plan::question()] { self.review.answer(reply, focus, screen, settled) } else { changed() };
        }
        if let Some(text) = self.written.then_some(reply).and_then(|reply| if let Reply::Text(text) = reply { Some(&text.text) } else { None }) {
            // The field is the card's own-words row: its text after the prompt's mark.
            let held = lines(&screen.text).and_then(|all| {
                bars(&all)?.0.iter().find_map(|row| option(row).filter(|row| row.key == OWN && row.selected))
            });
            return match held.and_then(|row| row.label.strip_prefix('❯').map(compact)) {
                Some(held) if held == compact(text) => Step::Submit(vec![key(Key::Enter)]),
                Some(held) if held.is_empty() && self.moved.take().is_some() => Step::Keys(vec![Input::Paste(text.clone())]),
                _ if !settled => Step::Wait,
                _ => Step::Fail(error("input", "The answer does not show in Grok's card. Check it in Terminal.")),
            };
        }
        let Some(card) = card(&screen.text) else {
            return if settled { Step::Fail(error("expired", "The prompt has ended")) } else { Step::Wait };
        };
        if prompt(screen).is_none_or(|shown| shown.questions != form.questions || shown.approval != form.approval) {
            return changed();
        }
        let now = (card.detail.clone(), card.rows.iter().map(|row| row.label.clone()).collect::<Vec<_>>());
        if *self.card.get_or_insert_with(|| now.clone()) != now {
            return changed();
        }
        // Grok has not drawn the last key's effect yet.
        if self.moved.as_ref() == Some(&card.rows) && !settled {
            return Step::Wait;
        }
        // Parked (Escape in Terminal), the card does not take the keys until Tab gives them back.
        let hints = lines(&screen.text).and_then(|all| bars(&all).map(|(_, hints)| hints.trim().to_owned())).unwrap_or_default();
        if ["Tab:permission", "Tab/Space:", "Tab:question"].iter().any(|parked| hints.starts_with(parked)) {
            self.moved = Some(card.rows);
            return Step::Keys(vec![key(Key::Tab)]);
        }
        let offered = card.offered();
        let target = match reply {
            Reply::Skip if !card.approval => return Step::Submit(vec![Input::Raw(b"X".to_vec())]),
            Reply::Skip => match offered.get(1).filter(|_| card.decides()) {
                Some(&deny) => deny,
                None => return changed(),
            },
            Reply::Text(text) => {
                if card.approval || text.text.trim().is_empty() || text.text.contains(|c: char| c.is_control()) {
                    return Step::Fail(error("invalid_input", "Grok's card takes one line of text."));
                }
                match card.rows.iter().position(|row| row.key == OWN) {
                    // 'z' goes to that row and opens its field.
                    Some(_) => {
                        self.written = true;
                        self.moved = Some(card.rows);
                        return Step::Keys(vec![Input::Raw(OWN.as_bytes().to_vec())]);
                    }
                    None => return changed(),
                }
            }
            Reply::Options(picks) => {
                let picks = picks.indices.iter().map(|&at| offered.get(usize::from(at)).copied()).collect::<Option<Vec<_>>>();
                let Some(picks) = picks.filter(|picks| !picks.is_empty()) else { return changed() };
                if form.questions[0].multiple {
                    // A digit ticks or unticks its row.
                    let wrong = offered.iter().find(|&&at| card.rows[at].ticked != Some(picks.contains(&at)));
                    return match wrong.map(|&at| card.rows[at].key.clone()) {
                        Some(digit) if digit.len() == 1 => {
                            self.moved = Some(card.rows);
                            Step::Keys(vec![Input::Raw(digit.into_bytes())])
                        }
                        Some(_) => changed(),
                        None => Step::Submit(vec![key(Key::Enter)]),
                    };
                }
                let [pick] = picks[..] else { return changed() };
                if !card.approval {
                    // A question's digit selects its row and goes on, as Return on it does.
                    return match card.rows[pick].key.as_str() {
                        digit if digit.len() == 1 => Step::Submit(vec![Input::Raw(digit.as_bytes().to_vec())]),
                        _ => changed(),
                    };
                }
                pick
            }
            _ => return Step::Fail(error("invalid_input", "Grok's card does not take this answer.")),
        };
        let Some(selected) = card.rows.iter().position(|row| row.selected) else { return changed() };
        if selected == target {
            return Step::Submit(vec![key(Key::Enter)]);
        }
        self.moved = Some(card.rows);
        Step::Keys(vec![key(if target > selected { Key::Down } else { Key::Up })])
    }
}

/// Ctrl+C ends a running turn, and the turn of an approval it turns down. On a question it only declines the question and
/// the turn goes on, so another follows. Typed text it would clear instead, and an idle prompt it would begin to quit.
/// A plan under review is given up first: no key stops the turn there.
fn stop(screen: &Screen, settled: bool) -> Step {
    if let Some(focus) = plan::focus(screen) {
        return plan::leave(focus, screen, settled);
    }
    if let Some(card) = card(&screen.text) {
        let ctrl_c = vec![Input::Raw(CTRL_C.to_vec())];
        return if card.approval { Step::Submit(ctrl_c) } else { Step::Keys(ctrl_c) };
    }
    match composer(screen) {
        Some(shown) if !shown.busy => if settled { Step::Done(Menu::default()) } else { Step::Wait },
        Some(shown) if shown.text.is_empty() => Step::Submit(vec![Input::Raw(CTRL_C.to_vec())]),
        Some(shown) if settled => Step::Fail(Error::other(backend::terminal_draft(AGENT, &shown.text))),
        None if settled => Step::Fail(unavailable(screen)),
        _ => Step::Wait,
    }
}

/// The screen shows no prompt that takes input: a refusal of now, not of the message, which stays queued in Chat.
fn unavailable(screen: &Screen) -> Error {
    if prompt(screen).is_some() {
        error("not_ready", "Grok is waiting for an answer in Terminal. Answer it there or in Chat first.")
    } else {
        error("not_ready", "Grok's prompt is not showing. Close what is open in Terminal first.")
    }
}

/// Typing into a process with several conversations open needs the screen to prove which one is shown.
pub fn unproven() -> Error {
    error("not_ready", "Grok has several conversations open, and its screen does not say which one this is. Open this one in Terminal, or close the others.")
}

#[cfg(test)]
#[path = "screen.test.rs"]
mod tests;
