//! Read agy's /model picker and operate it one confirmed redraw at a time.
//! Each request leaves the picker before answering. Browsing never commits a preview.
use super::*;

struct Page<'a> {
    rows: Vec<&'a str>,
    first: usize,
    total: usize,
    selected: usize,
    efforts: Vec<&'a str>,
    effort: usize,
}

fn page(screen: &Screen) -> Option<Page<'_>> {
    let all = lines(&screen.text)?;
    let end = last(&all)?;
    let footer = footer(all[end])?;
    if !footer.left.is_empty() || footer.model.is_empty() {
        return None;
    }
    let title = all[..end]
        .iter()
        .rposition(|line| *line == "Switch Model")?;
    let mut body = all[title + 1..end]
        .iter()
        .copied()
        .filter(|s| !s.is_empty());
    if body.next()?.trim() != "Search:" || !rule(body.next()?.trim()) {
        return None;
    }
    let mut rows = Vec::new();
    let mut selected = None;
    let mut efforts = Vec::new();
    let mut effort = 0;
    let mut range = None;
    while let Some(line) = body.next() {
        let text = line.trim();
        if text.starts_with("Keyboard:") {
            let keys = std::iter::once(text)
                .chain(body)
                .flat_map(str::split_whitespace)
                .collect::<Vec<_>>()
                .join(" ");
            if !keys.starts_with("Keyboard: ↑/↓ Navigate ")
                || !keys.ends_with("enter Select esc Go Back")
                || keys.contains("←/→ Effort") == efforts.is_empty()
            {
                return None;
            }
            let (first, total) = range.unwrap_or((0, rows.len()));
            return Some(Page {
                rows,
                first,
                total,
                selected: first + selected?,
                efforts,
                effort,
            });
        }
        // The range is the last line before the keys. Never index a page with
        // extra rows drawn underneath the bounds we just read.
        if range.is_some() {
            return None;
        }
        if let Some(window) = text
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(" items]"))
        {
            let (bounds, count) = window.split_once(" of ")?;
            let (start, stop) = bounds.split_once('-')?;
            let first = usize::try_from(number(start)?).ok()?.checked_sub(1)?;
            let total = number(count)? as usize;
            if first + rows.len() != number(stop)? as usize || first + rows.len() > total {
                return None;
            }
            range = Some((first, total));
        } else if let Some(track) = text.strip_prefix("Effort  ◂") {
            let (before, after) = track.strip_suffix('▸')?.split_once('◉')?;
            effort = before.matches('●').count();
            efforts = body.next()?.split_whitespace().collect();
            if efforts.len() != effort + 1 + after.matches('○').count() {
                return None;
            }
        } else if efforts.is_empty() {
            let name = if let Some(name) = line.strip_prefix("> ") {
                if selected.replace(rows.len()).is_some() {
                    return None;
                }
                name
            } else {
                line.strip_prefix("  ")?
            };
            let name = name
                .split_once(" (current")
                .map_or(name, |(name, _)| name)
                .trim();
            if name.is_empty() {
                return None;
            }
            rows.push(name);
        }
    }
    None
}

#[derive(Debug, Default)]
pub(super) struct Picker {
    opened: bool,
    rows: Vec<Option<String>>,
    expected: Option<(usize, Option<usize>)>,
    closing: Option<Result<(Vec<String>, Option<String>), Error>>,
    applying: Option<(String, Option<String>)>,
}

fn key(key: Key) -> Step {
    Step::Keys(vec![Input::Key(key)])
}

fn changed(settled: bool) -> Step {
    if settled {
        Step::Fail(error(
            "model",
            "Antigravity's model menu changed or could not be read. Check Terminal.",
        ))
    } else {
        Step::Wait
    }
}

impl Picker {
    fn close(&mut self, result: Result<(Vec<String>, Option<String>), Error>) -> Step {
        self.closing = Some(result);
        key(Key::Escape)
    }

    fn next(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        if self.closing.is_some() || self.applying.is_some() {
            if !composer(screen).is_some_and(|c| !c.busy && c.text.is_empty()) {
                return changed(settled);
            }
            if let Some(applied) = &self.applying {
                if footer_model(screen).as_ref() != Some(applied) {
                    return changed(settled);
                }
                return Step::Done(Menu {
                    current: Some(applied.0.clone()),
                    ..Default::default()
                });
            }
            return match self.closing.take().expect("closing picker") {
                Ok((names, current)) => Step::Done(Menu {
                    choices: names
                        .into_iter()
                        .map(|id| Choice {
                            label: id.clone(),
                            id,
                            detail: None,
                        })
                        .collect(),
                    current,
                    ..Default::default()
                }),
                Err(why) => Step::Fail(why),
            };
        }
        let Some(view) = page(screen) else {
            return changed(settled);
        };
        if self.rows.is_empty() {
            self.rows.resize(view.total, None);
        }
        if self.rows.len() != view.total {
            return changed(settled);
        }
        if let Some((row, effort)) = self.expected
            && (row != view.selected || effort.is_some_and(|n| n != view.effort))
        {
            return changed(settled);
        }
        for (index, &name) in view.rows.iter().enumerate() {
            let slot = &mut self.rows[view.first + index];
            if slot.as_deref().is_some_and(|old| old != name) {
                return changed(settled);
            }
            slot.get_or_insert_with(|| name.to_owned());
        }
        let target = match goal {
            Goal::Models => {
                if let Some(names) = self.rows.iter().cloned().collect::<Option<Vec<_>>>() {
                    return self.close(Ok((names, footer_model(screen).map(|p| p.0))));
                }
                None
            }
            Goal::Efforts { model } | Goal::Select { model, .. } => {
                let found = self.rows.iter().position(|row| row.as_ref() == Some(model));
                if found.is_none() && self.rows.iter().all(Option::is_some) {
                    return self.close(Err(error(
                        "model",
                        "Antigravity no longer lists this model.",
                    )));
                }
                found
            }
            _ => unreachable!(),
        };
        // Down wraps at the bottom, so a walk starting on any page sees every row.
        if target != Some(view.selected) {
            let up = target.is_some_and(|target| target < view.selected);
            let next = if up {
                view.selected - 1
            } else {
                (view.selected + 1) % view.total
            };
            self.expected = Some((next, None));
            return key(if up { Key::Up } else { Key::Down });
        }
        let current = view.efforts.get(view.effort).map(|s| s.to_string());
        let Goal::Select { model, effort } = goal else {
            return self.close(Ok((
                view.efforts.into_iter().map(str::to_owned).collect(),
                current,
            )));
        };
        if let Some(wanted) = effort {
            let Some(index) = view.efforts.iter().position(|&s| s == wanted) else {
                return self.close(Err(error(
                    "model",
                    "Antigravity does not offer that effort for this model.",
                )));
            };
            if index != view.effort {
                let left = index < view.effort;
                self.expected = Some((
                    view.selected,
                    Some(if left {
                        view.effort - 1
                    } else {
                        view.effort + 1
                    }),
                ));
                return key(if left { Key::Left } else { Key::Right });
            }
        }
        self.applying = Some((model.clone(), current));
        key(Key::Enter)
    }
}

impl Walk {
    pub(super) fn model(&mut self, goal: &Goal, screen: &Screen, settled: bool) -> Step {
        if self.picker.opened {
            return self.picker.next(goal, screen, settled);
        }
        if composer(screen).is_some_and(|c| c.busy) {
            return Step::Fail(error(
                "busy",
                "Wait for Antigravity to finish before changing models.",
            ));
        }
        if self.typed.is_some() && slash(screen).as_deref() != Some("/model") {
            return changed(settled);
        }
        match self.send("/model".into(), Mode::PROMPT, true, screen, settled) {
            Step::Submit(keys) => {
                self.picker.opened = true;
                Step::Keys(keys)
            }
            step => step,
        }
    }
}
