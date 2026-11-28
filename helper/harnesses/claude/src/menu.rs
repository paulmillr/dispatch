//! Native fixed prompts and one navigation walk; the mux performs all screen/key IO.
use crate::history::error;
use dispatch_helper_core::api::*;

const PROMPTS: [&str; 3] = ["Select model", "Switch model?", "Change effort level?"];
pub fn lines(s: &str) -> Option<impl DoubleEndedIterator<Item = &str> + Clone> {
    (s.len() <= 65_536).then(|| s.lines().map(str::trim))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub number: u64,
    pub name: String,
    pub detail: String,
    pub current: bool,
    pub default: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub choices: Vec<Row>,
    pub selected: String,
    pub effort: Option<String>,
    pub count: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup {
    pub model: Option<String>,
    pub effort: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub choices: Vec<Row>,
    pub selected: String,
    pub detail: String,
}

/// 1-3 digits, like the old patterns' `\d{1,3}`.
fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())?
}
/// e076fd7 ClaudeModelMenu row: `^(?:(❯)|[↑↓])?\s*(\d{1,3})\.\s+(.+)$`, label before the first
/// gap of 2+ spaces.
fn row(s: &str) -> Option<Row> {
    let (n, tail) = s
        .strip_prefix(['❯', '↑', '↓'])
        .unwrap_or(s)
        .trim_start()
        .split_once('.')?;
    let tail = tail.strip_prefix(char::is_whitespace)?.trim_start();
    if tail.is_empty() {
        return None;
    }
    let (name, detail) = tail.split_once("  ").unwrap_or((tail, ""));
    let plain = name.replace('✔', "").replace(" (recommended)", "");
    Some(Row {
        number: number(n)?,
        name: plain.trim().into(),
        detail: detail.trim().into(),
        current: name.contains('✔'),
        default: name.contains("(recommended)"),
    })
}
/// e076fd7 `(?:^|\s)([a-zA-Z][a-zA-Z0-9-]*) effort\b`, first match.
fn effort(s: &str) -> Option<String> {
    s.match_indices(" effort").find_map(|(at, word)| {
        let level = s[..at].rsplit(char::is_whitespace).next()?;
        (level.starts_with(|c: char| c.is_ascii_alphabetic())
            && level.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !s[at + word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        .then(|| level.to_ascii_lowercase())
    })
}
pub fn read(s: &str) -> Option<View> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().rposition(|s| *s == PROMPTS[0])?;
    let end = all
        .iter()
        .rposition(|s| s.contains("s to use this session only") && s.contains("Esc to cancel"))?;
    if end <= start
        || all[end + 1..]
            .iter()
            .any(|s| !s.chars().all(|c| matches!(c, '─' | '▔')))
    {
        return None;
    }
    let body = &all[start + 1..end];
    let (mut choices, mut selected, mut effort_, mut hidden) = (Vec::new(), None, None, None);
    for s in body {
        if let Some(row) = row(s) {
            if row.name.is_empty() || row.name.chars().count() >= 150 {
                return None;
            }
            if s.starts_with('❯') {
                selected = Some(row.name.clone());
            }
            choices.push(row);
        } else if let Some(level) = effort(s) {
            effort_ = Some(level);
        } else if let Some(n) = s
            .strip_prefix("… +")
            .and_then(|s| {
                s.strip_suffix(" models")
                    .or_else(|| s.strip_suffix(" model"))
            })
            .and_then(number)
        {
            hidden = Some(n);
        }
    }
    let total = choices.len() as u64 + hidden.unwrap_or(0);
    let count = ((hidden.is_some() || !body.iter().any(|s| s.starts_with(['↑', '↓'])))
        && total <= 100
        && choices
            .iter()
            .all(|r| (1..=total.max(1)).contains(&r.number)))
    .then_some(total);
    let unique = |key: fn(&Row) -> String| {
        choices
            .iter()
            .map(key)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == choices.len()
    };
    if choices.is_empty()
        || choices.len() > 100
        || !unique(|r| r.name.clone())
        || !unique(|r| r.number.to_string())
        || choices.iter().filter(|r| r.current).count() > 1
        || count == Some(choices.len() as u64) && !choices.iter().any(|r| r.current)
    {
        return None;
    }
    Some(View {
        choices,
        selected: selected?,
        effort: effort_,
        count,
    })
}
impl View {
    pub fn catalog(&self) -> Menu {
        Menu {
            default: self.choices.iter().find(|row| row.default).map(|row| row.name.clone()),
            result: None,
            choices: self
                .choices
                .iter()
                .map(|r| Choice {
                    id: r.name.clone(),
                    label: r.name.clone(),
                    detail: (!r.detail.is_empty()).then(|| r.detail.clone()),
                })
                .collect(),
            current: self
                .choices
                .iter()
                .find(|r| r.current)
                .map(|r| r.name.clone()),
        }
    }
}
pub fn model(s: &str) -> Option<String> {
    let (family, tail) = s.split_once(' ')?;
    if family.is_empty() || !family.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
    let v = &tail[..end];
    if end < tail.len() && !tail[end..].trim_start().starts_with('·') {
        return None;
    }
    if v.is_empty()
        || !v
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(format!(
        "claude-{}-{}",
        family.to_ascii_lowercase(),
        v.replace('.', "-")
    ))
}
/// The menu row a goal's model names: the row of that name, else the one row naming that model
/// id ("Fable 5.1" for claude-fable-5-1), else the one non-default row describing it
/// ("Opus 5.5 · …"), as the app's `AgentModelMenu.row(for:in:)` reads them. An app remembers
/// the id a conversation reported when no row it had read named it.
fn listed<'a>(rows: &'a [Row], target: &str) -> Option<&'a Row> {
    if let Some(row) = rows.iter().find(|r| r.name == target) {
        return Some(row);
    }
    let id = |s: &str| model(s).is_some_and(|m| m == target);
    let named: Vec<_> = rows.iter().filter(|r| id(&r.name)).collect();
    if let [row] = named[..] {
        return Some(row);
    }
    let described: Vec<_> = rows.iter().filter(|r| !r.default && id(&r.detail)).collect();
    match (named.is_empty(), &described[..]) {
        (true, [row]) => Some(row),
        _ => None,
    }
}
/// e076fd7 ClaudeStartupConfiguration: banner `Family N.N[ (…)][ with level effort] · `, the
/// live footer `<mark> level · /effort` wins over the banner's effort.
pub fn startup(s: &str) -> Option<Startup> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().position(|s| {
        s.trim_start_matches(|c: char| !c.is_ascii_alphabetic())
            .strip_prefix("Claude Code v")
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    })?;
    let prompt = all.iter().rposition(|s| s.starts_with('❯'))?;
    if prompt <= start + 2
        || border(all[prompt - 1]).is_none()
        || all[start + 2..prompt - 1]
            .iter()
            .any(|s| s.starts_with('❯'))
    {
        return None;
    }
    let banner = (|| {
        let line = all[start + 1].trim_start_matches(|c: char| !c.is_ascii_alphabetic());
        let family = line.find(|c: char| !c.is_ascii_alphabetic())?;
        let rest = line[family..].strip_prefix(' ')?;
        let version = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let model = model(&format!("{} {}", &line[..family], &rest[..version]))?;
        let mut tail = &rest[version..];
        if let Some(close) = tail.strip_prefix(" (").and_then(|t| t.find(')')) {
            tail = &tail[close + 3..];
        }
        let mut level = None;
        if let Some((value, rest)) = tail
            .strip_prefix(" with ")
            .and_then(|t| t.split_once(" effort"))
            .filter(|(v, _)| !v.is_empty() && v.bytes().all(|b| b.is_ascii_lowercase()))
        {
            level = Some(value.to_owned());
            tail = rest;
        }
        tail.starts_with(" · ").then_some((model, level))
    })();
    let live = all[prompt + 1..].iter().rev().find_map(|s| {
        let (mark, level) = s.strip_suffix(" · /effort")?.rsplit_once(' ')?;
        (!level.is_empty()
            && level.bytes().all(|b| b.is_ascii_lowercase())
            && mark.rsplit(char::is_whitespace).next()?.chars().count() == 1)
            .then(|| level.to_owned())
    });
    let (model, level) = banner.unzip();
    let effort = live.or(level.flatten());
    (model.is_some() || effort.is_some()).then_some(Startup { model, effort })
}
/// The footer Claude 2.1.331 draws under a switch confirmation's two rows.
const CONFIRMATION_FOOTER: &str = "Enter to confirm · Esc to cancel";
pub fn confirmation(s: &str) -> Option<Confirmation> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().rposition(|s| PROMPTS[1..].contains(s))?;
    let body = &all[start + 1..];
    if !body.iter().any(|s| {
        [
            "Your next response will be slower and use more tokens",
            "A PreModelSwitch hook asked you to confirm",
        ]
        .contains(s)
    }) {
        return None;
    }
    // e076fd7 ClaudeModelConfirmation: exactly the two rows, one marked, and nothing after them but, from Claude
    // 2.1.331, its footer.
    let rows: Vec<_> = body
        .iter()
        .filter(|s| ["❯ ", "1. ", "2. "].iter().any(|p| s.starts_with(p)))
        .collect();
    let names: Vec<_> = rows.iter().map(|s| s.replace("❯ ", "")).collect();
    if rows.len() != 2
        || !names[0].starts_with("1. Yes, switch to ")
        || names[1] != "2. No, go back"
        || all.iter().rev().filter(|s| !s.is_empty()).find(|s| **s != CONFIRMATION_FOOTER) != Some(rows[1])
        || all.iter().rev().filter(|s| !s.is_empty()).take_while(|s| **s == CONFIRMATION_FOOTER).count() > 1
        || rows.iter().filter(|s| s.starts_with("❯ ")).count() != 1
    {
        return None;
    }
    let choices: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| Row {
            number: index as u64 + 1,
            name: name[3..].into(),
            detail: String::new(),
            current: false,
            default: false,
        })
        .collect();
    let selected = choices[usize::from(!rows[0].starts_with("❯ "))]
        .name
        .clone();
    let detail = body
        .iter()
        .take_while(|s| *s != rows[0])
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(Confirmation {
        title: all[start].into(),
        choices,
        selected,
        detail,
    })
}
/// Claude's native permission panel: a full rule opens it; the "...?" question sits above the
/// numbered options (one marked "❯ ") and the footer "Esc to cancel ...". Detail: the panel's
/// lines above the question (tool kind, description, the command box without its frame).
pub fn permission(s: &str) -> Option<Confirmation> {
    let all: Vec<_> = lines(s)?.collect();
    let footer = all.iter().rposition(|s| !s.is_empty())?;
    if !all[footer].starts_with("Esc to cancel") {
        return None;
    }
    let mut rows = Vec::new();
    let mut title = None;
    for index in (0..footer).rev() {
        let line = all[index];
        if line.is_empty() && rows.is_empty() {
            continue;
        }
        let (marked, rest) = line.strip_prefix("❯ ").map_or((false, line), |r| (true, r));
        match rest
            .split_once(". ")
            .and_then(|(n, label)| Some((n.parse::<u64>().ok()?, label)))
        {
            Some((number, label)) => rows.insert(0, (marked, number, label)),
            None => {
                title = Some(index);
                break;
            }
        }
    }
    let title = title?;
    if rows.is_empty()
        || !all[title].ends_with('?')
        || rows.iter().enumerate().any(|(i, r)| r.1 != i as u64 + 1)
        || rows.iter().filter(|r| r.0).count() != 1
    {
        return None;
    }
    let start = all[..title].iter().rposition(|s| rule(s))?;
    let choices: Vec<_> = rows
        .iter()
        .map(|(_, number, label)| Row {
            number: *number,
            name: (*label).into(),
            detail: String::new(),
            current: false,
            default: false,
        })
        .collect();
    Some(Confirmation {
        title: all[title].into(),
        selected: rows.iter().find(|r| r.0).unwrap().2.into(),
        choices,
        detail: all[start + 1..title]
            .iter()
            .filter(|s| !s.is_empty() && !s.chars().all(|c| c == '╌'))
            .map(|s| s.strip_prefix("│ ").unwrap_or(s))
            .collect::<Vec<_>>()
            .join("\n"),
    })
}
/// The command whose report Chat reads from Claude's screen (`Usage`).
pub const USAGE: &str = "/usage";
/// A usage bar's glyphs (Claude Code 2.1.321 draws `██████▌   13% used`).
const BAR: [char; 11] = ['█', '▉', '▊', '▋', '▌', '▍', '▎', '▏', '░', '▒', '▓'];
/// A row of key hints ('f to fix 1 of 4 · d to day · w to week'): keys for the terminal, not the report.
fn hints(line: &str) -> bool {
    line.split('·').all(|part| {
        part.trim().split_once(" to ").is_some_and(|(key, action)| {
            !key.is_empty() && key.chars().count() <= 7 && !key.contains(' ') && !action.trim().is_empty()
        })
    })
}
/// A settings panel's footer: 'Esc to cancel' (Claude Code 2.1.321), or key hints with one for Esc
/// ('←/→ to switch · Esc to close', 2.1.332).
fn closes(line: &str) -> bool {
    line.starts_with("Esc to ") || hints(line) && line.split('·').any(|part| part.trim().starts_with("Esc to "))
}
/// Claude's settings panel on any tab (`Settings  Status   Config   Usage   Stats` over the tab's rows, its footer
/// under them, [closes]): the report its rows make, its bars down to their percentages, its white space collapsed, without
/// key hints; and whether a row still says it is loading.
pub fn usage(s: &str) -> Option<(String, bool)> {
    let all: Vec<&str> = lines(s)?.collect();
    let tabs = all.iter().rposition(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.first() == Some(&"Settings") && ["Status", "Config", "Usage"].iter().all(|tab| words.contains(tab))
    })?;
    let footer = all.iter().rposition(|line| !line.is_empty())?;
    if footer <= tabs || !closes(all[footer]) {
        return None;
    }
    let mut report: Vec<String> = Vec::new();
    let mut loading = false;
    for line in &all[tabs + 1..footer] {
        loading |= line.starts_with("Loading");
        if !line.is_empty() && hints(line) {
            continue;
        }
        let text = line.replace(BAR, " ").split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() || report.last().is_some_and(|last| !last.is_empty()) {
            report.push(text);
        }
    }
    while report.last().is_some_and(String::is_empty) {
        report.pop();
    }
    (!report.is_empty()).then(|| (report.join("\n"), loading))
}
/// Settled screens a typed `/usage` waits for its panel before it counts as a command like any other.
const OPENING: u8 = 2;
/// Settled screens a loading report waits before it is read as it stands.
const LOADING: u8 = 5;
/// `/usage` (Claude Code 2.1.321 opens its settings panel on the Usage tab, writes nothing to the transcript and
/// leaves nothing once closed): after the walk typed it and Enter, the panel's report is read once the screen
/// settled and nothing loads, Escape closes the panel, and the report is the command's result once the composer is
/// back. Only Escape is typed: the panel's letters act ('f to fix'). A panel that never opens leaves the command
/// as one typed (its output, if any, comes from the transcript).
#[derive(Default)]
pub struct Usage {
    report: Option<String>,
    waited: u8,
    escaped: u8,
}
impl Usage {
    pub fn step(&mut self, name: Option<&str>, screen: &Screen, settled: bool) -> Step {
        let escape = || Step::Keys(vec![Input::Key(Key::Escape)]);
        if let Some(report) = &self.report {
            let panel = usage(&screen.text).is_some();
            // Closed (the composer is back, or the settled screen shows no panel), or Escape no longer closes it.
            if !panel && (settled || ready(screen, true, name)) || settled && self.escaped >= 3 {
                return Step::Done(Menu {
                    result: Some(("Usage".into(), report.clone())),
                    ..Menu::default()
                });
            }
            if !settled {
                return Step::Wait;
            }
            self.escaped += 1;
            return escape();
        }
        match usage(&screen.text) {
            _ if !settled => Step::Wait,
            Some((_, true)) if self.waited < LOADING => {
                self.waited += 1;
                Step::Wait
            }
            Some((report, _)) => {
                self.report = Some(report);
                self.escaped = 1;
                escape()
            }
            None if self.waited < OPENING => {
                self.waited += 1;
                Step::Wait
            }
            None => Step::Done(Menu::default()),
        }
    }
}
/// The permission panel as a chat card (codex menu::interaction shape; answered by Goal::Choose).
pub fn prompt(screen: &Screen) -> Option<Interaction> {
    let panel = permission(&screen.text)?;
    Some(Interaction {
        key: None,
        turn: None,
        record: None,
        id: format!("prompt:{}", panel.title),
        approval: false,
        blocking: true,
        questions: vec![Question {
            id: "prompt".into(),
            header: panel.title.clone(),
            text: panel.detail,
            secret: false,
            options: panel
                .choices
                .iter()
                .map(|row| Choice {
                    id: row.number.to_string(),
                    label: row.name.clone(),
                    detail: None,
                })
                .collect(),
            multiple: false,
            custom: false,
            blocks: Vec::new(),
        }],
    })
}
/// The cursor sits right after the prompt marker with faint text behind it: a placeholder or a
/// suggestion, nothing typed.
fn faint_only(screen: &Screen) -> bool {
    screen.faint_tail
        && screen.text.lines().nth(screen.cursor.1 as usize).is_some_and(|s| {
            s.chars().take(screen.cursor.0 as usize).collect::<String>().trim() == "❯"
        })
}
/// `name`: the verified registration name. USER DECISION 2026-10-03 (diverges from c1654cc
/// isEmptyComposer): Claude draws it into the top rule after /rename ('──── name ─'); only that
/// exact name is accepted there.
pub fn ready(screen: &Screen, working: bool, name: Option<&str>) -> bool {
    let Some(mut all) = lines(&screen.text).map(Iterator::collect::<Vec<_>>) else {
        return false;
    };
    if faint_only(screen) {
        if let Some(row) = all.get_mut(screen.cursor.1 as usize) {
            *row = "❯";
        }
    }
    let Some(prompt) = all.iter().rposition(|s| s.starts_with('❯')) else {
        return false;
    };
    if prompt == 0 || all[prompt] != "❯" || !all.get(prompt + 1).is_some_and(|s| rule(s)) {
        return false;
    }
    let Some(label) = border(all[prompt - 1]) else {
        return false;
    };
    if !label.is_empty() && name != Some(label) {
        return false;
    }
    footer(&all[prompt + 2..], working)
}
/// What the composer holds, its rows joined and whitespace collapsed, when the screen shows the
/// composer as `ready` checks it (the frame, the session name, the footer) and nothing else.
pub fn drafted(screen: &Screen, working: bool, name: Option<&str>) -> Option<String> {
    let all: Vec<&str> = lines(&screen.text)?.collect();
    let prompt = all.iter().rposition(|s| s.starts_with('❯'))?;
    let end = prompt + all[prompt..].iter().position(|s| rule(s))?;
    let label = border(all[prompt.checked_sub(1)?])?;
    if (!label.is_empty() && name != Some(label)) || !footer(&all[end + 1..], working) {
        return None;
    }
    let content = all[prompt..end].join(" ");
    let content = content.strip_prefix('❯').unwrap_or(&content);
    Some(content.split_whitespace().collect::<Vec<_>>().join(" "))
}
/// The rows under the composer: no other rule, and Claude's footer.
fn footer(below: &[&str], working: bool) -> bool {
    !below.iter().any(|s| rule(s))
        && below.iter().any(|s| {
            if s.contains("esc to interrupt") {
                return working;
            }
            mode(s)
                || s.contains("for shortcuts")
                || s.contains("for agents")
                || *s == "paste again to expand"
                || s.match_indices("← ").any(|(start, _)| {
                    let rest = &s[start + "← ".len()..];
                    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                    digits > 0
                        && rest[digits..].strip_prefix(" agent").is_some_and(|tail| {
                            let tail = tail.strip_prefix('s').unwrap_or(tail);
                            tail.is_empty() || tail.starts_with(char::is_whitespace)
                        })
                })
        })
}
/// Claude 2.1.293's permission-mode footer ('⏵⏵ auto mode on (shift+tab to cycle) · …',
/// '⏸ manual mode on · …'). At 80 columns or fewer it truncates before '← for agents' and
/// before 'esc to interrupt', so it shows the composer but not whether a turn is running.
fn mode(s: &str) -> bool {
    s.strip_prefix("⏵⏵ ")
        .or_else(|| s.strip_prefix("⏸ "))
        .and_then(|rest| rest.split([' ', '·', '(']).take_while(|word| !word.is_empty()).last())
        == Some("on")
}
// Empty for a plain rule, otherwise the literal session name within the rule.
fn border(s: &str) -> Option<&str> {
    if !s.starts_with('─') || !s.ends_with('─') {
        return None;
    }
    let label = s.trim_matches('─');
    if label.is_empty() {
        return Some(label);
    }
    label
        .strip_prefix(' ')?
        .strip_suffix(' ')
        .filter(|s| !s.contains('─'))
}
fn rule(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c == '─')
}

/// Claude's live status permits input: idle, or mid-turn while steering. Claude Code reports a
/// turn as "busy" (2.1.28x) or "working" (earlier releases).
pub fn input(status: &str, name: Option<&str>, screen: &Screen, mode: Mode) -> bool {
    let steering = mode == Mode::Steer;
    ready(screen, steering, name)
        && (status == "idle" || steering && ["working", "busy"].contains(&status))
}

/// A narrow footer drops 'esc to interrupt'; a busy status with the composer up still interrupts.
pub fn interrupt(status: &str, name: Option<&str>, screen: &Screen) -> bool {
    !["idle", "waiting", "unknown"].contains(&status)
        && (["working", "busy"].contains(&status) && ready(screen, true, name)
            || lines(&screen.text).is_some_and(|lines| {
            lines
                .filter(|line| !line.is_empty())
                .rev()
                .take(4)
                .any(|line| line.to_lowercase().contains("esc to interrupt"))
            }))
}

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    Start,
    Models,
    Target,
    Efforts,
    Restore,
    Apply,
    Ask,
    Enter,
    Verify,
    Exit,
    /// Pasting a send's images one at a time, each until its placeholder shows.
    Attach,
}
/// Settled screens (about a second each) a pasted image may show nothing before it counts as
/// missed: Claude Code reads (and may scale) the file before the placeholder shows.
const PATIENCE: u8 = 5;
/// A text without white space (a composer row wraps anywhere).
fn compact(text: &str) -> String {
    text.split_whitespace().collect()
}
/// Claude Code's placeholder for a pasted image path: `[Image #n]`, n counting per session.
fn placeholder(s: &str) -> bool {
    s.strip_prefix("[Image #")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}
/// A text that starts like a command, fenced so Claude takes it as a message.
fn fence(text: &str) -> String {
    if !text.trim_start().starts_with(['/', '!']) {
        return text.to_owned();
    }
    let mut counts = [0usize; 2];
    let mut longest = [0usize; 2];
    for character in text.chars() {
        for (index, marker) in ['`', '~'].iter().enumerate() {
            counts[index] = if character == *marker { counts[index] + 1 } else { 0 };
            longest[index] = longest[index].max(counts[index]);
        }
    }
    let index = usize::from(longest[0] > longest[1]);
    let fence = ['`', '~'][index].to_string().repeat(3.max(longest[index] + 1));
    format!("{fence}\n{text}{}{fence}", if text.ends_with('\n') { "" } else { "\n" })
}
#[derive(Default)]
pub struct Walk {
    /// The last semantic keys this walk sent.
    pub inputs: Vec<Input>,
    /// Core's flag for the next screen: the 1 s settle sample (a clamped end) versus a change
    /// or a 40 ms sample. None (direct callers) falls back to "same text as the last screen".
    pub settled: Option<bool>,
    goal: Option<Goal>,
    stage: Stage,
    rows: Vec<Row>,
    ring: Vec<String>,
    visited: Vec<String>,
    direction: usize,
    original: Option<String>,
    active: Option<String>,
    scope: Option<Confirmation>,
    decision: usize,
    pub(crate) cancelled: bool,
    opening: bool,
    previous: Option<View>,
    /// The settled menu when the last arrow key was sent, until its result settles.
    before: Option<View>,
    /// The previous delivered screen text: core re-delivers it unchanged at the settle deadline.
    raw: Option<String>,
    /// A read catalog or effort list, returned once Escape has closed the menu (Stage::Exit).
    result: Option<Menu>,
    /// A walk that cannot go on with the menu open: returned once Escape has closed it
    /// (Stage::Exit), so no failure leaves /model in the terminal.
    failure: Option<Error>,
    /// Stage::Attach: images pasted so far, the composer they made (their placeholders, and the
    /// paths Claude kept as text), the paths of those that showed nothing in time (sent as path
    /// lines with the text instead), and the settled screens the last paste has waited.
    pasted: usize,
    draft: String,
    missed: Vec<String>,
    waited: u8,
}
impl Walk {
    /// codex's choose (c1654cc ChatCommands.chooseCommandOption :578-628): Up/Down toward the
    /// chosen option, Enter on it, Escape dismisses; done once the panel left the screen. Claude
    /// redraws its selection later than core's 40 ms samples: after an arrow the next key waits
    /// for the selection to move (or the settle mark), and Enter/Escape are sent once.
    fn choose(
        &mut self,
        title: &str,
        choice: Option<u32>,
        screen: &Screen,
        repeated: bool,
    ) -> Step {
        let Some(panel) = permission(&screen.text).filter(|panel| panel.title == title) else {
            self.goal = None;
            return Step::Done(Menu::default());
        };
        if self.stage == Stage::Verify
            || self
                .scope
                .as_ref()
                .is_some_and(|before| before.selected == panel.selected)
                && !repeated
        {
            return Step::Wait;
        }
        let Some(choice) = choice else {
            self.stage = Stage::Verify;
            return Step::Keys(self.keys(5));
        };
        let Some(target) = panel.choices.get(choice as usize) else {
            return Step::Fail(error(
                "question",
                "The question changed. Check the current question before answering.",
            ));
        };
        let selected = panel
            .choices
            .iter()
            .find(|r| r.name == panel.selected)
            .unwrap();
        let key = match target.number.cmp(&selected.number) {
            std::cmp::Ordering::Equal => {
                self.stage = Stage::Verify;
                4
            }
            order => usize::from(order == std::cmp::Ordering::Greater),
        };
        self.scope = Some(panel);
        Step::Keys(self.keys(key))
    }
    fn keys(&mut self, index: usize) -> Vec<Input> {
        self.inputs = vec![match index {
            0 => Input::Key(Key::Up),
            1 => Input::Key(Key::Down),
            2 => Input::Key(Key::Left),
            3 => Input::Key(Key::Right),
            4 => Input::Key(Key::Enter),
            5 => Input::Key(Key::Escape),
            _ => Input::Text("s".into()),
        }];
        self.inputs.clone()
    }
    fn key(&mut self, index: usize) -> Step {
        if index < 4 {
            self.before = self.previous.clone();
        }
        Step::Keys(self.keys(index))
    }
    /// Escape out of the menu, then fail with `failure` (Stage::Exit).
    fn abandon(&mut self, failure: Error) -> Step {
        self.failure = Some(failure);
        self.stage = Stage::Exit;
        self.key(5)
    }
    fn open(&mut self) -> Step {
        self.inputs = vec![Input::Text("/model".into()), Input::Key(Key::Enter)];
        Step::Keys(self.inputs.clone())
    }
    /// Stage::Attach: paste each image path alone (Claude Code reads the file and shows
    /// `[Image #n]`), wait for its placeholder, then paste the text with the path lines of files
    /// and of images that showed nothing in time; Enter follows. A path Claude does not take as
    /// an image stays in the composer as text: it is that image's path, kept where it is (never
    /// pasted again). Anything else in the composer, once the screen settled, fails the walk
    /// before Enter: nothing is sent twice or with input that is not this send's.
    fn attach(&mut self, goal: &Goal, name: Option<&str>, screen: &Screen, settled: bool) -> Step {
        let Goal::Send { text, mode, attachments, .. } = goal else {
            return Step::Fail(error("input", "Not a send"));
        };
        let images: Vec<&Attachment> = attachments.iter().filter(|attachment| attachment.image).collect();
        if self.pasted > 0 {
            let path = images[self.pasted - 1].path.as_str();
            let now = drafted(screen, *mode == Mode::Steer, name);
            // What the composer gained since the last paste (rows wrap anywhere: no white space).
            let added = now.as_deref().and_then(|now| compact(now).strip_prefix(&compact(&self.draft)).map(str::to_owned));
            match (now, added.as_deref()) {
                // Its placeholder showed.
                (Some(now), Some(added)) if added.strip_prefix("[Image#").is_some_and(|rest| placeholder(&format!("[Image #{rest}"))) => {
                    self.draft = now;
                }
                // Claude kept the path as text: it read no image there. The path stays.
                (Some(now), Some(added)) if added == compact(path) => {
                    self.draft = now;
                }
                // Nothing yet: Claude may still be reading the file.
                (Some(_), Some("")) => {
                    if !settled {
                        return Step::Wait;
                    }
                    self.waited += 1;
                    if self.waited < PATIENCE {
                        return Step::Wait;
                    }
                    // Nothing showed in time: its path goes as a line with the text.
                    self.missed.push(path.to_owned());
                }
                // A frame between two states (a partial redraw, a menu): only a settled screen counts.
                _ if !settled => return Step::Wait,
                _ => return Step::Fail(error("input", "Claude's prompt changed while attaching. Check it in Terminal.")),
            }
        }
        if let Some(next) = images.get(self.pasted) {
            self.pasted += 1;
            self.waited = 0;
            self.inputs = vec![Input::Paste(next.path.clone())];
            return Step::Keys(self.inputs.clone());
        }
        let paths: Vec<&str> = attachments
            .iter()
            .filter(|attachment| !attachment.image || self.missed.contains(&attachment.path))
            .map(|attachment| attachment.path.as_str())
            .collect();
        // After a placeholder or a path the text is no command; Claude adds no space before a paste.
        let literal = if self.draft.is_empty() {
            attachment::fallback(&fence(text), &paths)
        } else {
            let literal = attachment::fallback(text, &paths);
            if literal.trim().is_empty() { literal } else { format!(" {literal}") }
        };
        if literal.trim().is_empty() {
            self.stage = Stage::Exit;
            return Step::Submit(self.keys(4));
        }
        self.stage = Stage::Enter;
        self.inputs = vec![Input::Paste(literal)];
        Step::Keys(self.inputs.clone())
    }
    pub fn answer(&mut self, answers: Vec<(String, Answer)>) -> Result<Sent, Error> {
        self.inputs.clear();
        let scope = self
            .scope
            .as_ref()
            .filter(|_| self.stage == Stage::Ask)
            .ok_or_else(|| error("expired", "Claude's confirmation changed"))?;
        if answers.len() != 1 || answers[0].0 != "confirmation" {
            return Err(error("invalid", "Choose one confirmation answer"));
        }
        let decision = match &answers[0].1 {
            Answer::Options(v) if v.len() == 1 && v[0] < 2 => v[0],
            Answer::Skip => 1,
            _ => return Err(error("invalid", "Choose Yes or No")),
        };
        let choice = scope
            .choices
            .get(decision)
            .ok_or_else(|| error("changed", "Claude's confirmation changed"))?;
        let selected = choice.name == scope.selected;
        self.decision = decision;
        self.cancelled = decision == 1;
        self.stage = if selected {
            Stage::Verify
        } else {
            Stage::Enter
        };
        Ok(Sent::Keys(self.keys(if selected {
            4
        } else {
            self.decision
        })))
    }
    pub fn next(
        &mut self,
        session: &str,
        status: &str,
        name: Option<&str>,
        goal: &Goal,
        screen: &Screen,
    ) -> Step {
        self.inputs.clear();
        if self.goal.as_ref() != Some(goal) {
            self.goal = Some(goal.clone());
            self.stage = Stage::Start;
            self.visited.clear();
            self.direction = 0;
            self.cancelled = false;
            self.scope = None;
            self.opening = false;
            self.previous = None;
            self.before = None;
            self.result = None;
            self.failure = None;
            self.pasted = 0;
            self.draft.clear();
            self.missed.clear();
            self.waited = 0;
        }
        let repeated = self
            .settled
            .take()
            .unwrap_or(self.raw.as_deref() == Some(screen.text.as_str()));
        self.raw = Some(screen.text.clone());
        if let Goal::Choose { title, choice } = goal {
            return self.choose(title, *choice, screen, repeated);
        }
        if matches!(goal, Goal::Send { .. } | Goal::Stop) {
            if self.stage == Stage::Exit {
                self.goal = None;
                return Step::Done(Menu::default());
            }
            if self.stage == Stage::Enter {
                self.stage = Stage::Exit;
                return Step::Submit(self.keys(4));
            }
            if self.stage == Stage::Attach {
                return self.attach(goal, name, screen, repeated);
            }
            let valid = !matches!(goal, Goal::Send { text, .. }
                if text.bytes().any(|b| b < 32 && b != b'\n' && b != b'\t'));
            let redraw = !repeated && lines(&screen.text).is_some_and(|all| {
                let all: Vec<_> = all.collect();
                let bottom = all.iter().rposition(|s| rule(s)).unwrap_or(0);
                let top = all[..bottom].iter().rposition(|s| border(s).is_some())
                    .map_or(0, |row| row + 1);
                !all[top..bottom].iter().any(|s| s.starts_with('❯'))
                    || !(top..bottom).contains(&(screen.cursor.1 as usize))
            });
            // The session could take this send; only the text in its prompt is in the way.
            let held = match goal {
                Goal::Send { mode, .. }
                    if valid && !faint_only(screen)
                        && (status == "idle" || *mode == Mode::Steer && ["working", "busy"].contains(&status)) =>
                {
                    drafted(screen, *mode == Mode::Steer, name).filter(|text| !text.is_empty())
                }
                _ => None,
            };
            return match goal {
                Goal::Stop if interrupt(status, name, screen) => {
                    self.stage = Stage::Exit;
                    Step::Submit(self.keys(5))
                }
                Goal::Send {
                    text,
                    mode,
                    command,
                    attachments,
                } if valid && input(status, name, screen, *mode) =>
                {
                    if attachments.iter().any(|attachment| attachment.image) {
                        self.stage = Stage::Attach;
                        return self.attach(goal, name, screen, false);
                    }
                    // Only the typed text is fenced (a command takes no attachments); the path
                    // lines follow the fence, and an empty text is never fenced.
                    let paths: Vec<&str> = attachments.iter().map(|attachment| attachment.path.as_str()).collect();
                    let literal = if *command { text.clone() } else { attachment::fallback(&fence(text), &paths) };
                    self.inputs = vec![Input::Paste(literal)];
                    self.stage = Stage::Enter;
                    Step::Keys(self.inputs.clone())
                }
                Goal::Send { mode: Mode::Prompt, .. }
                    if valid && status == "idle"
                        && (redraw || ready(screen, true, name) && !ready(screen, false, name)) =>
                {
                    // Registration can finish before the native composer redraw reaches us.
                    // A missing prompt marker may be a partial redraw; a visible draft is refused.
                    Step::Wait
                }
                _ => Step::Fail(held.map_or_else(
                    || error("input", "Claude's current prompt or session does not allow input"),
                    |text| terminal_draft("Claude", &text),
                )),
            };
        }
        match self.stage {
            Stage::Ask => return Step::Wait,
            Stage::Enter => {
                let now = confirmation(&screen.text);
                let same = |now: &Confirmation, old: &Confirmation| {
                    now.title == old.title && now.choices == old.choices
                };
                // Claude redraws the highlight after the arrow, later than core's 40 ms samples:
                // the unchanged confirmation counts as changed only once the screen settled.
                if !repeated
                    && now.as_ref().zip(self.scope.as_ref()).is_some_and(|(now, old)| {
                        same(now, old) && now.selected == old.selected
                    })
                {
                    return Step::Wait;
                }
                if !now.is_some_and(|now| {
                    self.scope.as_ref().is_some_and(|old| {
                        old.choices
                            .get(self.decision)
                            .is_some_and(|choice| same(&now, old) && now.selected == choice.name)
                    })
                }) {
                    return Step::Fail(error(
                        "changed",
                        "Claude's confirmation changed; open Terminal",
                    ));
                }
                self.stage = Stage::Verify;
                return self.key(4);
            }
            Stage::Apply => {
                if let Some(scope) = confirmation(&screen.text) {
                    let q = Question {
                        blocks: Vec::new(),
                        id: "confirmation".into(),
                        header: scope.title.clone(),
                        text: scope.detail.clone(),
                        secret: false,
                        multiple: false,
                        custom: false,
                        options: scope
                            .choices
                            .iter()
                            .map(|r| Choice {
                                id: r.number.to_string(),
                                label: r.name.clone(),
                                detail: None,
                            })
                            .collect(),
                    };
                    self.scope = Some(scope);
                    self.stage = Stage::Ask;
                    return Step::Ask(Interaction {
                        key: None,
                        turn: None,
                        record: None,
                        id: format!("menu:{session}"),
                        approval: false,
                        blocking: true,
                        questions: vec![q],
                    });
                }
                if ready(screen, false, name) {
                    self.stage = Stage::Verify;
                    self.opening = true;
                    return self.open();
                }
                return Step::Wait;
            }
            Stage::Exit => {
                if read(&screen.text).is_some()
                    || confirmation(&screen.text).is_some()
                    || !ready(screen, false, name)
                {
                    return Step::Wait;
                }
                self.goal = None;
                if let Some(failure) = self.failure.take() {
                    return Step::Fail(failure);
                }
                return Step::Done(self.result.take().unwrap_or_else(|| Menu {
                    default: None,
                    result: None,
                    choices: Vec::new(),
                    current: self.active.clone(),
                }));
            }
            _ => {}
        }
        let Some(view) = read(&screen.text) else {
            self.previous = None;
            return if matches!(self.stage, Stage::Start | Stage::Verify)
                && !self.opening
                && ready(screen, false, name)
            {
                self.opening = true;
                self.open()
            } else {
                Step::Wait
            };
        };
        // c1654cc ChatModelPicker.swift:474-499: a menu counts once two samples agree; after an
        // arrow key it must also differ from the menu before the key, unless the unchanged
        // screen comes back at the settle deadline (a clamped end).
        let settled = self.previous.as_ref() == Some(&view)
            && self
                .before
                .as_ref()
                .is_none_or(|before| *before != view || repeated);
        if (matches!(self.stage, Stage::Start | Stage::Verify) || self.before.is_some()) && !settled
        {
            self.previous = Some(view);
            return Step::Wait;
        }
        self.before = None;
        self.opening = false;
        if self.stage == Stage::Start {
            self.active = view
                .choices
                .iter()
                .find(|r| r.current)
                .map(|r| r.name.clone());
            self.stage = if *goal == Goal::Models {
                self.rows.clear();
                Stage::Models
            } else {
                Stage::Target
            };
        }
        for row in &view.choices {
            if !self.rows.iter().any(|r| r.name == row.name) {
                self.rows.push(row.clone())
            }
        }
        // One bounded two-direction walk for clamped/wrapping models and effort.
        if matches!(self.stage, Stage::Models | Stage::Efforts) {
            let models = self.stage == Stage::Models;
            let value = if models {
                Some(view.selected.clone())
            } else {
                view.effort.clone()
            };
            if let Some(value) = value {
                if !models && !self.ring.contains(&value) {
                    if self.direction == 0 {
                        self.ring.insert(0, value.clone())
                    } else {
                        self.ring.push(value.clone())
                    }
                }
                let full = models
                    && view.count.is_some_and(|n| {
                        self.rows.len() == n as usize
                            && (1..=n).all(|i| self.rows.iter().any(|r| r.number == i))
                    });
                if full {
                    self.stage = Stage::Restore
                } else if self.visited.contains(&value)
                    || self.visited.len() == if models { 100 } else { 16 }
                {
                    // e076fd7 loadClaudeChoices: a value revisited after a real move closed a
                    // full wrap; only a clamped end (no move) turns the walk around. Efforts use
                    // the same rule (2.1.283's effort ring wraps; walking it back adds nothing).
                    let wrapped = self.visited.last() != Some(&value);
                    if self.direction == 0 && !wrapped {
                        self.direction = 1;
                        self.visited.clear()
                    } else {
                        self.stage = Stage::Restore
                    }
                }
                if self.stage != Stage::Restore {
                    self.visited.push(value);
                    return self.key(if models {
                        1 - self.direction
                    } else {
                        2 + self.direction
                    });
                }
            } else {
                self.stage = Stage::Restore
            }
        }
        let target = match goal {
            // e076fd7 ChatModelPicker.loadClaudeChoices leaves the highlight where the catalog
            // walk ended; only the effort walk restores (loadClaudeEfforts).
            Goal::Models => view.selected.clone(),
            Goal::Efforts { model } | Goal::Select { model, .. } => {
                listed(&self.rows, model).map_or_else(|| model.clone(), |row| row.name.clone())
            }
            _ => return Step::Fail(error("invalid", "Not a model goal")),
        };
        let target = target.as_str();
        if view.selected != target {
            let Some(row) = self.rows.iter().find(|r| r.name == target) else {
                return self.abandon(error("changed", "Choose a listed Claude model"));
            };
            let selected = view
                .choices
                .iter()
                .find(|r| r.name == view.selected)
                .unwrap();
            return self.key(usize::from(selected.number < row.number));
        }
        let current = self.active.as_deref() == Some(target);
        if self.stage == Stage::Target {
            self.original = view.effort.clone();
            self.visited.clear();
            self.direction = 0;
            if matches!(goal, Goal::Efforts { .. }) {
                self.ring.clear();
                self.stage = Stage::Efforts;
                return self.next(session, status, name, goal, screen);
            }
            self.stage = Stage::Restore;
        }
        let level = match goal {
            Goal::Select { effort, .. } => effort.as_ref(),
            Goal::Efforts { .. } => self.original.as_ref(),
            _ => None,
        };
        if self.stage != Stage::Verify && level != view.effort.as_ref() && level.is_some() {
            let target = level.and_then(|s| self.ring.iter().position(|r| r == s));
            let current = view
                .effort
                .as_ref()
                .and_then(|s| self.ring.iter().position(|r| r == s));
            let (Some(target), Some(current)) = (target, current) else {
                return self.abandon(error(
                    "changed",
                    "This Claude effort is no longer available",
                ));
            };
            return self.key(2 + usize::from(current < target));
        }
        // The chat picker has no close call, so a read leaves no menu in Terminal: Escape, and
        // Stage::Exit returns the result once the composer is back. Select reopens /model.
        match goal {
            Goal::Models => {
                self.rows.sort_by_key(|r| r.number);
                self.result = Some(
                    View {
                        choices: self.rows.clone(),
                        ..view
                    }
                    .catalog(),
                );
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Efforts { .. } => {
                const RANK: [&str; 9] = [
                    "ultracode",
                    "ultra",
                    "max",
                    "xhigh",
                    "high",
                    "medium",
                    "low",
                    "minimal",
                    "none",
                ];
                let mut values = self.ring.clone();
                values.sort_by_key(|s| RANK.iter().position(|r| r == s).unwrap_or(RANK.len()));
                let empty = values.is_empty();
                let choices = if empty {
                    vec![Choice {
                        id: "default".into(),
                        label: "Default".into(),
                        detail: Some("This model has no adjustable effort".into()),
                    }]
                } else {
                    values
                        .iter()
                        .map(|s| {
                            let mut chars = s.chars();
                            Choice {
                                id: s.clone(),
                                label: chars.next().unwrap().to_uppercase().collect::<String>()
                                    + chars.as_str(),
                                detail: None,
                            }
                        })
                        .collect()
                };
                self.result = Some(Menu {
                    default: empty.then(|| "default".into()),
                    result: None,
                    choices,
                    current: if empty {
                        Some("default".into())
                    } else if current {
                        self.original.clone()
                    } else {
                        None
                    },
                });
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Select { effort, .. } if self.stage == Stage::Verify => {
                if !self.cancelled
                    && (view.choices.iter().find(|r| r.current).map(|r| r.name.as_str()) != Some(target)
                        || &view.effort != effort)
                {
                    return Step::Fail(error(
                        "changed",
                        "Claude did not confirm the change; check Terminal before retrying",
                    ));
                }
                self.active = view
                    .choices
                    .iter()
                    .find(|r| r.current)
                    // 2.1.302 rows name the model ("Opus 5.5") and describe it; older ones put it in the detail.
                    .map(|r| crate::menu::model(&r.detail).or_else(|| crate::menu::model(&r.name)).unwrap_or_else(|| r.name.clone()));
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Select { .. } => {
                self.stage = Stage::Apply;
                self.key(6)
            }
            _ => Step::Fail(error("invalid", "Not a model goal")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Claude 2.1.293 composers captured from tmux at 60 and 120 columns.
    fn screen(footer: &str) -> Screen {
        let rule = "─".repeat(60);
        Screen {
            text: format!("✢ Churning… (6s · ↓ 187 tokens)\n{rule}\n❯ \n{rule}\n  {footer}\n"),
            cursor: (2, 2),
            faint_tail: false,
        }
    }

    #[test]
    fn narrow_mode_footer_is_a_composer() {
        for footer in [
            "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for",
            "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for PR status · ← for …",
            "⏸ manual mode on · gh auth login for PR",
            "⏸ plan mode on · gh auth login for PR",
            "⏵⏵ accept edits on · gh auth login for PR",
        ] {
            let screen = screen(footer);
            assert!(ready(&screen, false, None), "{footer}");
            assert!(input("idle", None, &screen, Mode::Prompt), "{footer}");
            // The footer cannot show a running turn; the registry status does.
            assert!(!input("busy", None, &screen, Mode::Prompt), "{footer}");
            assert!(input("busy", None, &screen, Mode::Steer), "{footer}");
            assert!(interrupt("busy", None, &screen), "{footer}");
            assert!(!interrupt("idle", None, &screen), "{footer}");
        }
        assert!(!ready(&screen("⏵⏵ auto mode o…"), false, None));
        assert!(!ready(&screen("gh auth login for PR status"), false, None));
    }

    #[test]
    fn wide_working_footer_needs_steering() {
        let screen = screen(
            "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for PR status · esc to interrupt · ← for agents",
        );
        assert!(!ready(&screen, false, None));
        assert!(ready(&screen, true, None));
        assert!(interrupt("busy", None, &screen));
    }

    fn composer(content: &str) -> Screen {
        let rule = "─".repeat(60);
        let footer = "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for";
        Screen {
            text: format!("Claude Code\n{rule}\n❯ {content}\n{rule}\n  {footer}\n"),
            cursor: (2 + content.chars().count() as u32, 2),
            faint_tail: false,
        }
    }

    const FOLDER: &str = "/home/sam/.dispatch/attachments/0123456789abcdef0123456789abcdef";

    fn send(text: &str, names: &[&str]) -> Goal {
        let attachments = names
            .iter()
            .map(|name| Attachment { path: format!("{FOLDER}/{name}"), image: name.ends_with(".png") })
            .collect();
        Goal::Send { text: text.into(), mode: Mode::Prompt, command: false, attachments }
    }

    fn step(walk: &mut Walk, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        walk.settled = Some(settled);
        walk.next("s-1", "idle", None, goal, screen)
    }

    fn paste(text: impl Into<String>) -> Step {
        Step::Keys(vec![Input::Paste(text.into())])
    }

    #[test]
    fn images_are_pasted_alone_until_their_placeholders_show_then_the_text() {
        let goal = send("Describe these", &["a.png", "notes.txt", "b.png"]);
        let mut walk = Walk::default();
        assert_eq!(step(&mut walk, &goal, &composer(""), false), paste(format!("{FOLDER}/a.png")));
        // Not shown yet: wait (a sample before the settle mark).
        assert_eq!(step(&mut walk, &goal, &composer(""), false), Step::Wait);
        assert_eq!(step(&mut walk, &goal, &composer("[Image #7]"), false), paste(format!("{FOLDER}/b.png")));
        assert_eq!(
            step(&mut walk, &goal, &composer("[Image #7] [Image #8]"), false),
            paste(format!(" Describe these\n\n{FOLDER}/notes.txt"))
        );
        assert_eq!(
            step(&mut walk, &goal, &composer("[Image #7] [Image #8] Describe these"), false),
            Step::Submit(vec![Input::Key(Key::Enter)])
        );
        assert!(matches!(step(&mut walk, &goal, &composer(""), false), Step::Done(_)));
    }

    #[test]
    fn only_images_submit_once_their_placeholders_show() {
        let goal = send("", &["a.png"]);
        let mut walk = Walk::default();
        assert_eq!(step(&mut walk, &goal, &composer(""), false), paste(format!("{FOLDER}/a.png")));
        assert_eq!(step(&mut walk, &goal, &composer("[Image #1]"), false), Step::Submit(vec![Input::Key(Key::Enter)]));
    }

    #[test]
    fn an_image_that_shows_nothing_in_time_goes_as_a_path_line() {
        let goal = send("Look", &["a.png", "b.png"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        // Claude may still be reading it: several settled screens before it counts as missed.
        for _ in 1..PATIENCE {
            assert_eq!(step(&mut walk, &goal, &composer(""), true), Step::Wait);
        }
        assert_eq!(step(&mut walk, &goal, &composer(""), true), paste(format!("{FOLDER}/b.png")));
        assert_eq!(
            step(&mut walk, &goal, &composer("[Image #2]"), false),
            paste(format!(" Look\n\n{FOLDER}/a.png"))
        );
    }

    #[test]
    fn a_slow_placeholder_is_still_its_images() {
        let goal = send("Look", &["a.png", "b.png"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        for _ in 1..PATIENCE {
            assert_eq!(step(&mut walk, &goal, &composer(""), true), Step::Wait);
        }
        // Shown just before the deadline: credited, and b.png only pasted now.
        assert_eq!(step(&mut walk, &goal, &composer("[Image #1]"), true), paste(format!("{FOLDER}/b.png")));
        assert_eq!(step(&mut walk, &goal, &composer("[Image #1] [Image #2]"), false), paste(" Look"));
    }

    #[test]
    fn a_path_claude_keeps_as_text_stays_and_is_never_pasted_again() {
        let goal = send("Look", &["a.png", "b.png", "notes.txt"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        // Claude read no image there: the path is in the composer as text. On to the next image.
        let kept = format!("{FOLDER}/a.png");
        assert_eq!(step(&mut walk, &goal, &composer(&kept), false), paste(format!("{FOLDER}/b.png")));
        assert_eq!(
            step(&mut walk, &goal, &composer(&format!("{kept} [Image #3]")), false),
            paste(format!(" Look\n\n{FOLDER}/notes.txt"))
        );
        // Wrapped over two rows it is the same path.
        let goal = send("", &["a.png"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        let rule = "─".repeat(60);
        let footer = "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for";
        let (head, tail) = kept.split_at(40);
        let wrapped = Screen { text: format!("{rule}\n❯ {head}\n  {tail}\n{rule}\n  {footer}\n"), cursor: (4, 3), faint_tail: false };
        // Nothing else to paste: the path in the composer is the message.
        assert_eq!(step(&mut walk, &goal, &wrapped, false), Step::Submit(vec![Input::Key(Key::Enter)]));
    }

    #[test]
    fn anything_else_in_the_composer_fails_before_enter_once_settled() {
        let goal = send("Look", &["a.png"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        // Someone's typing, or half a redraw: a frame that has not settled waits.
        assert_eq!(step(&mut walk, &goal, &composer("draft"), false), Step::Wait);
        let menu = Screen { text: "Claude Code\n  1. Yes\n  2. No\n".into(), cursor: (0, 0), faint_tail: false };
        assert_eq!(step(&mut walk, &goal, &menu, false), Step::Wait);
        let failed = step(&mut walk, &goal, &composer("draft"), true);
        assert!(matches!(failed, Step::Fail(Error { code: "input", .. })), "{failed:?}");
        // A placeholder and more: not this paste's alone.
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        assert!(matches!(step(&mut walk, &goal, &composer("[Image #1] [Image #2]"), true), Step::Fail(_)));
        // A draft that was already there refuses the send before anything is pasted.
        let mut walk = Walk::default();
        let refused = step(&mut walk, &goal, &composer("draft"), false);
        assert!(matches!(&refused, Step::Fail(Error { code: "terminal_draft", message }) if message.contains("“draft”")), "{refused:?}");
        // Another reason to refuse is not blamed on the prompt: a busy session, a suggestion.
        let mut walk = Walk::default();
        let busy = walk.next("s", "busy", None, &goal, &composer("draft"));
        assert!(matches!(busy, Step::Fail(Error { code: "input", .. })), "{busy:?}");
        let mut suggestion = composer("try this");
        suggestion.faint_tail = true;
        suggestion.cursor = (2, 1);
        let mut walk = Walk::default();
        assert!(!matches!(step(&mut walk, &goal, &suggestion, false), Step::Fail(Error { code: "terminal_draft", .. })));
    }

    #[test]
    fn files_alone_go_as_path_lines_after_the_fenced_text() {
        let goal = send("/compact these", &["notes.txt"]);
        let mut walk = Walk::default();
        // Only the typed text is fenced: the path lines follow the fence.
        assert_eq!(
            step(&mut walk, &goal, &composer(""), false),
            paste(format!("```\n/compact these\n```\n\n{FOLDER}/notes.txt"))
        );
        // A file alone is its path, never fenced (Claude takes `/a/b` as a message, not a command).
        let goal = send("", &["notes.pdf"]);
        let mut walk = Walk::default();
        assert_eq!(step(&mut walk, &goal, &composer(""), false), paste(format!("{FOLDER}/notes.pdf")));
        // Every image missed and no text: the path lines alone, unfenced.
        let goal = send("", &["a.png"]);
        let mut walk = Walk::default();
        step(&mut walk, &goal, &composer(""), false);
        for _ in 1..PATIENCE {
            step(&mut walk, &goal, &composer(""), true);
        }
        assert_eq!(step(&mut walk, &goal, &composer(""), true), paste(format!("{FOLDER}/a.png")));
    }

    #[test]
    fn a_wrapped_composer_is_read_whole() {
        let rule = "─".repeat(40);
        let footer = "⏵⏵ auto mode on (shift+tab to cycle) · gh auth login for";
        let screen = Screen {
            text: format!("{rule}\n❯ [Image #1] [Image #2] [Image #3]\n  [Image #4]\n{rule}\n  {footer}\n"),
            cursor: (12, 2),
            faint_tail: false,
        };
        assert_eq!(drafted(&screen, false, None).as_deref(), Some("[Image #1] [Image #2] [Image #3] [Image #4]"));
        assert_eq!(drafted(&composer(""), false, None).as_deref(), Some(""));
    }

    // Claude 2.1.311's switch confirmation, as the 2026-10-30 VM run showed it.
    fn switch(no: bool) -> Screen {
        let (yes, back) = if no { ("  ", "❯ ") } else { ("❯ ", "  ") };
        Screen {
            text: format!(
                "❯ /model\n{}\n Switch model?\n Your next response will be slower and use more tokens\n\n \
                 This conversation is cached for the current model.\n\n   {yes}1. Yes, switch to Fable 5.1\n   {back}2. No, go back\n",
                "▔".repeat(40)
            ),
            cursor: (0, 0),
            faint_tail: false,
        }
    }

    /// Claude's /model menu: Default (Opus 5.5, current) highlighted, then Fable 5.1 and Sonnet 5.5.
    fn models() -> Screen {
        Screen {
            text: format!(
                "❯ /model\n{}\n Select model\n Switch between Claude models.\n\n \
                 ❯ 1. Default (recommended) ✔  Opus 5.5 · Most capable for complex work\n   \
                 2. Fable 5.1                 Fable 5.1 · Best for everyday tasks\n   \
                 3. Sonnet 5.5                Sonnet 5.5 · Fastest\n\n \
                 ● High effort (default) ← → to adjust\n\n \
                 Enter to confirm · s to use this session only · Esc to cancel\n",
                "▔".repeat(40)
            ),
            cursor: (0, 0),
            faint_tail: false,
        }
    }

    #[test]
    fn a_model_id_selects_the_row_naming_it() {
        assert_eq!(read(&models().text).map(|view| view.choices.len()), Some(3));
        let goal = Goal::Select { model: "claude-fable-5-1".into(), effort: Some("high".into()) };
        let mut walk = Walk::default();
        assert_eq!(step(&mut walk, &goal, &models(), false), Step::Wait);
        assert_eq!(step(&mut walk, &goal, &models(), false), Step::Keys(vec![Input::Key(Key::Down)]));
    }

    #[test]
    fn an_unlisted_model_closes_the_menu_before_failing() {
        let goal = Goal::Select { model: "claude-nova-9".into(), effort: Some("high".into()) };
        let mut walk = Walk::default();
        assert_eq!(step(&mut walk, &goal, &models(), false), Step::Wait);
        assert_eq!(step(&mut walk, &goal, &models(), false), Step::Keys(vec![Input::Key(Key::Escape)]));
        // Until the composer is back the menu is still closing.
        assert_eq!(step(&mut walk, &goal, &models(), true), Step::Wait);
        assert!(matches!(
            step(&mut walk, &goal, &composer(""), true),
            Step::Fail(Error { code: "changed", .. })
        ));
    }

    /// Claude 2.1.331's switch confirmation: a longer cache note and a footer under the rows.
    #[test]
    fn a_confirmation_may_end_with_its_footer() {
        let screen = format!(
            "❯ /model\n{}\n  Switch model?\n  Your next response will be slower and use more tokens\n\n  \
             This conversation is cached for the current model. Switching to Opus 5.5 means the full history gets re-read.\n\n  \
             ❯ 1. Yes, switch to Opus 5.5\n    2. No, go back\n\n  Enter to confirm · Esc to cancel\n",
            "▔".repeat(40)
        );
        let scope = confirmation(&screen).unwrap();
        assert_eq!(scope.selected, "Yes, switch to Opus 5.5");
        assert_eq!(scope.choices.len(), 2);
        assert!(scope.detail.ends_with("means the full history gets re-read."));
        // Anything else after the rows is still not a confirmation.
        assert_eq!(confirmation(&format!("{screen}  Enter to confirm · Esc to cancel\n")), None);
        assert_eq!(confirmation(&format!("{screen}❯ ordinary prompt\n")), None);
    }

    #[test]
    fn declining_a_switch_waits_for_the_highlight_to_move() {
        let goal = Goal::Select { model: "fable".into(), effort: Some("high".into()) };
        let asked = || {
            let mut walk = Walk::default();
            walk.goal = Some(goal.clone());
            walk.stage = Stage::Ask;
            walk.scope = confirmation(&switch(false).text);
            assert_eq!(
                walk.answer(vec![("confirmation".into(), Answer::Options(vec![1]))]),
                Ok(Sent::Keys(vec![Input::Key(Key::Down)]))
            );
            walk
        };
        // Samples before Claude redraws the highlight are not a changed confirmation.
        let mut walk = asked();
        assert_eq!(step(&mut walk, &goal, &switch(false), false), Step::Wait);
        assert_eq!(step(&mut walk, &goal, &switch(true), false), Step::Keys(vec![Input::Key(Key::Enter)]));
        // A highlight that never moved by the settle mark still fails.
        let mut walk = asked();
        assert!(matches!(step(&mut walk, &goal, &switch(false), true), Step::Fail(_)));
    }

    #[test]
    fn a_malformed_switch_confirmation_is_refused_not_indexed() {
        let goal = Goal::Select { model: "fable".into(), effort: Some("high".into()) };
        let malformed = || {
            let mut scope = confirmation(&switch(false).text).unwrap();
            scope.choices.pop();
            scope
        };

        let mut walk = Walk::default();
        walk.goal = Some(goal.clone());
        walk.stage = Stage::Ask;
        walk.scope = Some(malformed());
        assert!(matches!(
            walk.answer(vec![("confirmation".into(), Answer::Skip)]),
            Err(Error { code: "changed", .. })
        ));

        walk.stage = Stage::Enter;
        walk.scope = Some(malformed());
        walk.decision = 1;
        assert!(matches!(step(&mut walk, &goal, &switch(true), true), Step::Fail(_)));
    }

    /// Claude Code 2.1.321's `/usage` panel at 72 columns (figures made up), under the conversation's banner.
    fn panel(loading: bool) -> Screen {
        let limits = if loading {
            "   Loading usage…\n".to_owned()
        } else {
            [
                "   Current week (all models)",
                "   ████▌                                              9% used",
                "   Resets Jan 4 at 9am (Etc/UTC)",
                "",
                "   Current week (Example)",
                "   ██                                                 4% used",
                "   Resets Jan 4 at 9am (Etc/UTC)",
                "",
                "   What's contributing to your usage?",
                "   Approximate · sessions on this machine only",
                "",
                "   61%  Start fresh when you switch tasks · run /clear",
                "",
                "   f to fix 1 of 1 · d to day · w to week",
                "",
                "   Usage credits",
                "   Usage credits are off · /usage-credits to turn them on",
                "",
            ]
            .join("\n")
        };
        Screen {
            text: format!(
                " ▐▛███▜▌   Claude Code v2.1.321\n\n   Settings  Status   Config   Usage   Stats\n\n   Session\n\n   \
                 Total cost:            $0.0000\n   Total duration (API):  0s\n\n{limits}\n   Esc to cancel\n\n\n"
            ),
            cursor: (0, 0),
            faint_tail: false,
        }
    }

    /// Claude Code 2.1.332's `/usage` panel with an API key (figures made up): "Estimated cost", a prompt cache
    /// row, and key hints for a footer.
    fn panel_332() -> Screen {
        Screen {
            text: " ▐▛███▜▌   Claude Code v2.1.332\n\n  Settings  Status   Config   Usage   Stats\n\n  Session\n  \
                   Estimated cost:         $0.0040\n  Total duration (API):   4s\n  Total duration (wall):  5s\n  \
                   Usage by model:\n  example-model:          200 input, 160 output ($0.0040)\n  \
                   Prompt cache (main):    2 requests · 0% of input tokens from cache · no misses\n    \n  \
                   ←/→ to switch · Esc to close\n\n\n"
                .into(),
            cursor: (0, 0),
            faint_tail: false,
        }
    }

    #[test]
    fn usage_panel_with_key_hints_for_a_footer_reads_as_its_report() {
        let (report, loading) = usage(&panel_332().text).expect("the usage panel");
        assert!(!loading);
        assert_eq!(
            report,
            "Session\nEstimated cost: $0.0040\nTotal duration (API): 4s\nTotal duration (wall): 5s\nUsage by model:\n\
             example-model: 200 input, 160 output ($0.0040)\n\
             Prompt cache (main): 2 requests · 0% of input tokens from cache · no misses"
        );
        assert!(closes("←/→ to switch · Esc to close") && closes("Esc to cancel"));
        assert!(!closes("←/→ to switch · d to day"));
    }

    #[test]
    fn usage_panel_reads_as_its_report() {
        let (report, loading) = usage(&panel(false).text).expect("the usage panel");
        assert!(!loading);
        assert_eq!(
            report,
            "Session\n\nTotal cost: $0.0000\nTotal duration (API): 0s\n\nCurrent week (all models)\n9% used\n\
             Resets Jan 4 at 9am (Etc/UTC)\n\nCurrent week (Example)\n4% used\nResets Jan 4 at 9am (Etc/UTC)\n\n\
             What's contributing to your usage?\nApproximate · sessions on this machine only\n\n\
             61% Start fresh when you switch tasks · run /clear\n\nUsage credits\n\
             Usage credits are off · /usage-credits to turn them on"
        );
        assert!(usage(&panel(true).text).is_some_and(|(_, loading)| loading));
        // A composer, or a permission panel (its footer is Esc's too), is no settings panel.
        assert_eq!(usage(&screen("⏵⏵ auto mode on (shift+tab to cycle) · ← for agents").text), None);
        assert!(hints("f to fix 1 of 4 · d to day · w to week"));
        assert!(!hints("Approximate · sessions on this machine only"));
        assert!(!hints("Usage credits are off · /usage-credits to turn them on"));
    }

    /// After Enter: the settled, loaded panel is read, Escape closes it (the only key), and the report is the
    /// result once the composer is back; a frame between changes waits.
    #[test]
    fn usage_is_read_then_closed() {
        let composer = screen("⏵⏵ auto mode on (shift+tab to cycle) · ← for agents");
        let escape = Step::Keys(vec![Input::Key(Key::Escape)]);
        let mut reading = Usage::default();
        assert_eq!(reading.step(None, &panel(false), false), Step::Wait);
        assert_eq!(reading.step(None, &panel(true), true), Step::Wait, "loading");
        assert_eq!(reading.step(None, &panel(false), true), escape);
        assert_eq!(reading.step(None, &panel(false), false), Step::Wait, "Escape not drawn yet");
        assert_eq!(reading.step(None, &panel(false), true), escape, "Escape again on a settled panel");
        let Step::Done(menu) = reading.step(None, &composer, false) else { panic!("done once the composer is back") };
        let (title, text) = menu.result.expect("the report");
        assert_eq!(title, "Usage");
        assert!(text.starts_with("Session\n\nTotal cost: $0.0000") && text.contains("9% used"));
        // Escape that never closes it: the report is the result all the same, after three.
        let mut stuck = Usage::default();
        assert_eq!(stuck.step(None, &panel(false), true), escape);
        assert_eq!(stuck.step(None, &panel(false), true), escape);
        assert_eq!(stuck.step(None, &panel(false), true), escape);
        assert!(matches!(stuck.step(None, &panel(false), true), Step::Done(Menu { result: Some(_), .. })));
        // Still loading after five settled screens: read as it stands.
        let mut slow = Usage::default();
        for _ in 0..LOADING {
            assert_eq!(slow.step(None, &panel(true), true), Step::Wait);
        }
        assert_eq!(slow.step(None, &panel(true), true), escape);
    }

    /// A `/usage` that opens no panel (another version, a command of its own) is a typed command like any other.
    #[test]
    fn usage_without_its_panel_is_a_typed_command() {
        let composer = screen("⏵⏵ auto mode on (shift+tab to cycle) · ← for agents");
        let mut reading = Usage::default();
        assert_eq!(reading.step(None, &composer, false), Step::Wait);
        for _ in 0..OPENING {
            assert_eq!(reading.step(None, &composer, true), Step::Wait);
        }
        assert_eq!(reading.step(None, &composer, true), Step::Done(Menu::default()));
    }
}
