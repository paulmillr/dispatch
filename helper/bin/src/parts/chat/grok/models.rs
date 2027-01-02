//! Grok's `/model` command, which lists its choices above the prompt while it is typed: the models after '/model ', and a
//! model's efforts after its name. Reading them runs nothing (Ctrl+C clears the prompt, and the list goes with it);
//! choosing types the whole command. Grok keeps a model chosen so as its default, as when it is chosen in Terminal.
use super::*;

const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The list above the prompt: its rows, the selected one, the one in use and how many there are in all (the number at the
/// upper rule's end), of which it shows a window.
struct Page {
    rows: Vec<String>,
    selected: usize,
    current: Option<String>,
    total: usize,
}

fn page(screen: &Screen) -> Option<Page> {
    let all = lines(&screen.text)?;
    // In minimal mode it is under the prompt, with a foot in place of its lower rule.
    let below = minimal::bottom(&all);
    let list = match &below {
        Some(bottom) => bottom.list,
        None => {
            let bottom = frame(&all)?.top.checked_sub(1).filter(|&at| rule(all[at]))?;
            &all[all[..bottom].iter().rposition(|row| rule(row))?..bottom]
        }
    };
    let (upper, listed) = list.split_first()?;
    let (mut selected, mut current, mut rows) = (None, None, Vec::new());
    for row in listed {
        let row = row.trim();
        let name = row.strip_prefix("❯ ").inspect(|_| selected = Some(rows.len())).unwrap_or(row);
        let marked = [" (current", " (active"].iter().find_map(|mark| name.split_once(mark));
        // A name is one column; what follows a gap describes it.
        let name = marked.map_or(name, |(name, _)| name).split("  ").next().unwrap_or_default().trim();
        if name.is_empty() {
            return None;
        }
        if marked.is_some() {
            current = Some(name.to_owned());
        }
        rows.push(name.to_owned());
    }
    let total = upper.trim().trim_matches('─').parse().unwrap_or(rows.len());
    Some(Page { selected: selected?, rows, current, total })
}

/// A lower edge's first part: 'Fixture Deep (medium)' -> ("Fixture Deep", Some("medium")).
pub(super) fn named(part: &str) -> (String, Option<String>) {
    let effort = part.strip_suffix(')').and_then(|part| part.rsplit_once(" (")).filter(|(_, effort)| EFFORTS.contains(effort));
    effort.map_or_else(|| (part.to_owned(), None), |(name, effort)| (name.to_owned(), Some(effort.to_owned())))
}

#[derive(Debug, Default)]
pub(super) struct Picker {
    /// What was typed into the prompt.
    typed: Option<String>,
    /// Its Return went: the prompt comes back empty, its lower edge naming the model.
    applied: bool,
    names: Vec<String>,
    current: Option<String>,
    moved: Option<String>,
    /// The prompt is being cleared: what to answer then.
    closing: Option<(Vec<String>, Option<String>)>,
}

fn changed(settled: bool) -> Step {
    if settled {
        Step::Fail(error("model", "Grok's model menu changed or could not be read. Check Terminal."))
    } else {
        Step::Wait
    }
}

fn choices(names: Vec<String>, current: Option<String>) -> Menu {
    Menu { choices: names.into_iter().map(|name| Choice { id: name.clone(), label: name, detail: None }).collect(), current, ..Default::default() }
}

impl Picker {
    fn close(&mut self, names: Vec<String>, current: Option<String>) -> Step {
        self.closing = Some((names, current));
        // With text in the prompt Ctrl+C clears it.
        Step::Keys(vec![Input::Raw(CTRL_C.to_vec())])
    }

    fn next(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        let shown = composer(screen);
        let Some(typed) = &self.typed else {
            let typed = match goal {
                Goal::Efforts { model } => format!("/model {model} "),
                Goal::Select { model, effort: Some(effort) } => format!("/model {model} {effort}"),
                Goal::Select { model, .. } => format!("/model {model}"),
                _ => "/model ".to_owned(),
            };
            return match shown {
                Some(shown) if shown.busy => Step::Fail(error("busy", "Wait for Grok to finish before changing models.")),
                Some(shown) if shown.text.is_empty() => {
                    self.typed = Some(typed.clone());
                    Step::Keys(vec![Input::Paste(typed)])
                }
                Some(shown) if settled => Step::Fail(Error::other(backend::terminal_draft(AGENT, &shown.text))),
                None if settled => Step::Fail(unavailable(screen)),
                _ => Step::Wait,
            };
        };
        let Some(shown) = shown else { return changed(settled) };
        let page = page(screen);
        let empty = shown.text.is_empty() && page.is_none();
        if let Some((names, current)) = &self.closing {
            return if empty { Step::Done(choices(names.clone(), current.clone())) } else { changed(settled) };
        }
        // What the command still takes ('<model> [window] [effort]') is drawn after the cursor.
        let typing = compact(&shown.text).starts_with(&compact(typed));
        match goal {
            Goal::Select { model: wanted, effort } => {
                if self.applied && empty {
                    let (name, now) = model(screen).unwrap_or_default();
                    return if name == *wanted && effort.as_ref().is_none_or(|effort| now.as_ref() == Some(effort)) {
                        Step::Done(Menu { current: Some(name), ..Default::default() })
                    } else {
                        changed(settled)
                    };
                }
                if !typing || !settled {
                    return changed(settled && !typing);
                }
                // Once for the command; again for each thing it asks that was not chosen here (the context window, an
                // effort), whose selected row is the model's own default.
                if self.applied && page.is_none() {
                    return changed(true);
                }
                self.applied = true;
                Step::Keys(vec![key(Key::Enter)])
            }
            Goal::Efforts { .. } => match page {
                _ if !typing => changed(settled),
                Some(page) if page.rows.iter().all(|row| EFFORTS.contains(&row.to_lowercase().as_str())) => {
                    let current = page.current.map(|name| name.to_lowercase());
                    self.close(page.rows.iter().map(|row| row.to_lowercase()).collect(), current)
                }
                // None, or it asks for its context window first.
                _ if settled => self.close(Vec::new(), None),
                _ => Step::Wait,
            },
            _ => {
                let Some(page) = page.filter(|_| typing) else { return changed(settled) };
                let on = page.rows[page.selected].clone();
                if self.moved.as_ref() == Some(&on) && !settled {
                    return Step::Wait;
                }
                self.current = self.current.take().or(page.current);
                for name in page.rows {
                    if !self.names.contains(&name) {
                        self.names.push(name);
                    }
                }
                if self.names.len() >= page.total || self.moved.as_ref() == Some(&on) {
                    let (names, current) = (std::mem::take(&mut self.names), self.current.take().or_else(|| model(screen).map(|(name, _)| name)));
                    return self.close(names, current);
                }
                self.moved = Some(on);
                Step::Keys(vec![key(Key::Down)])
            }
        }
    }
}

impl Walk {
    pub(super) fn model(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        self.picker.next(goal, screen, settled)
    }
}
