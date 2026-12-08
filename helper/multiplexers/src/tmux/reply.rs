//! Replies: what each command line asks, and how its answer (or a subscription's value) becomes state. Lines are
//! read by field name through the command's format, so any client's queries can be followed.
use super::format::{self, Field, Record};
use super::{Query, Scope, Tmux};
use crate::{Adapter, Client, Id, Model, Out, Pane, Session, Window, simd};

impl Tmux {
    /// The commands of a line sent to tmux: what each reply block will answer, and subscriptions.
    pub(super) fn ask(&mut self, line: &[u8]) {
        self.lines = self
            .lines
            .checked_add(1)
            .expect("tmux command counter exhausted");
        // Words are never longer than the line.
        let mut bytes = Vec::with_capacity(line.len());
        for words in format::commands(line, &mut bytes) {
            let verb = words[0];
            let has = |flag: &str| words.contains(&flag.as_bytes());
            let target = format::flag(&words, "-t").map(|target| {
                let field = match target.first() {
                    Some(b'%') => Field::PaneId,
                    Some(b'@') => Field::WindowId,
                    _ => Field::SessionId,
                };
                (field, target)
            });
            let (scope, format) = match verb {
                b"list-windows" if !has("-a") => {
                    (Scope::Windows, format::flag(&words, "-F"))
                }
                b"list-panes" if has("-s") && !has("-a") && target.is_none() => {
                    (Scope::Panes, format::flag(&words, "-F"))
                }
                b"list-panes" if !has("-a") => (Scope::Some, format::flag(&words, "-F")),
                b"display-message" if has("-p") && target.is_none() => {
                    (Scope::Current, words.last().copied())
                }
                b"display-message" if has("-p") => (Scope::Some, words.last().copied()),
                b"list-clients" if target.is_none() => (Scope::Clients, format::flag(&words, "-F")),
                _ => (Scope::Other, None),
            };
            if verb == b"refresh-client"
                && let Some(spec) = format::flag(&words, "-B")
            {
                // `name:what:format` subscribes, `name` alone ends it.
                let mut parts = simd::splitn(spec, 3, b':');
                let name = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
                match (parts.next(), parts.next()) {
                    (Some(_), Some(format)) => {
                        let fields = format::fields(format);
                        let query = Query {
                            scope: Scope::Some,
                            complete: false,
                            fields,
                            target: None,
                            line: 0,
                            last: false,
                snapshot: false,
                        };
                        self.subscriptions.insert(name, query);
                    }
                    _ => {
                        self.subscriptions.remove(&name);
                    }
                }
            }
            let fields = format.map(format::fields).unwrap_or_default();
            let identity = if scope == Scope::Windows { Field::WindowId } else { Field::PaneId };
            let complete = matches!(scope, Scope::Windows | Scope::Panes) && !has("-f") && fields.contains(&Some(identity));
            let target = target
                .filter(|_| matches!(scope, Scope::Some | Scope::Windows))
                .map(|(field, value)| (field, value.to_vec()));
            self.pending.push_back(Query {
                scope,
                complete,
                fields,
                target,
                line: self.lines,
                last: false,
                snapshot: false,
            });
        }
    }

    /// One line of a reply or subscription, by field name.
    pub(super) fn record(
        &mut self,
        model: &mut Model,
        scope: Scope,
        record: &Record,
        seen: &mut Vec<Id>,
    ) {
        let field = |field| record.get(field);
        let text = String::from_utf8_lossy;
        let key = |value| std::str::from_utf8(value).ok().filter(|key| key.len() > 1);
        let window = field(Field::WindowId)
            .and_then(key)
            .and_then(|key| self.window(model, key));
        let pane = field(Field::PaneId)
            .and_then(key)
            .and_then(|key| self.pane(model, key));
        if let Some(window) = window {
            if let Some(value)=field(Field::WindowAffinity).and_then(|v|std::str::from_utf8(v).ok()).and_then(super::affinity::Affinity::parse){self.groups.windows.insert(window,value);}
            if field(Field::WindowActive)==Some(b"1")||scope==Scope::Current{self.groups.active=Some(window);}
            if let (Some(full), Some(visible)) = (
                field(Field::WindowLayout),
                field(Field::WindowVisibleLayout),
            ) {
                let _ = self.layout(model, window, full, visible);
            }
            if let Some(name) = field(Field::WindowName) {
                model.set(window, |w: &mut Window| &mut w.name, text(name));
            }
            if let Some(flags) = field(Field::WindowRawFlags) {
                Self::flags(model, window, flags);
            }
            // Renamed: tmux no longer names it after its program.
            if let Some(automatic) = field(Field::AutomaticRename) {
                model.set(window, |w: &mut Window| &mut w.renamed, automatic == b"0");
            }
            if let Some(session) = self
                .session
                .filter(|_| field(Field::WindowActive) == Some(b"1") || scope == Scope::Current)
            {
                model.set(session, |s: &mut Session| &mut s.active, Some(window));
            }
            if scope == Scope::Windows {
                seen.push(window);
            }
        }
        if let Some(pane) = pane {
            if field(Field::ClientPid).is_some(){
                let pid=|name|field(name).and_then(|v|std::str::from_utf8(v).ok()?.parse::<u32>().ok()).filter(|pid|*pid>1);
                self.client=pid(Field::ServerPid).zip(pid(Field::ClientPid));
            }
            if field(Field::PanePid).is_some(){
                let pid=|name|field(name).and_then(|v|std::str::from_utf8(v).ok()?.parse::<u32>().ok()).filter(|pid|*pid>1);
                if let (Some(pid),Some(server))=(pid(Field::PanePid),pid(Field::ServerPid)){self.processes.insert(pane,(pid,server));}else{self.processes.remove(&pane);}
            }
            // A size tmux could have (`SIDE`): a larger one never reaches a terminal.
            let number = |name| field(name).and_then(|bytes| std::str::from_utf8(bytes).ok()?.parse::<u16>().ok()).filter(|size| *size <= super::SIDE);
            if let (Some(cols), Some(rows)) = (number(Field::PaneWidth), number(Field::PaneHeight)) {
                model.resize(pane, cols, rows);
                self.sized.insert(pane);
            }
            let facts = [
                (
                    Field::PaneTitle,
                    (|p| &mut p.title) as fn(&mut Pane) -> &mut String,
                ),
                (Field::PaneCurrentCommand, |p| &mut p.command),
                (Field::PaneCurrentPath, |p| &mut p.directory),
                (Field::PaneTty, |p| &mut p.tty),
            ];
            for (name, fact) in facts {
                if let Some(value) = field(name) {
                    model.set(pane, fact, text(value));
                }
            }
            // In a window list or the current window, the pane is the window's active one.
            let owner = if matches!(scope, Scope::Windows | Scope::Current) {
                window
            } else {
                None
            };
            let owner = owner.or_else(|| {
                (field(Field::PaneActive) == Some(b"1"))
                    .then(|| model.node(pane)?.parent)
                    .flatten()
            });
            if let Some(owner) = owner.filter(|owner| !self.drive || scope == Scope::Current || Some(*owner) != self.groups.active) {
                self.active(model, owner, pane);
            }
            if scope == Scope::Panes {
                seen.push(pane);
            }
        }
        let ours = self.session.filter(|session| {
            field(Field::SessionId)
                .and_then(key)
                .and_then(|key| self.keys.id(key))
                == Some(*session)
        });
        if let (Some(session), Some(name)) = (ours, field(Field::SessionName)) {
            self.groups.native_name = Some(text(name).into_owned());
            model.set(session, |s: &mut Session| &mut s.name, text(name));
        }
        if let Some(session) = ours.filter(|_| scope == Scope::Clients) {
            let size = |name| {
                field(name)
                    .and_then(|v| std::str::from_utf8(v).ok()?.parse().ok())
                    .unwrap_or(0)
            };
            let name = field(Field::ClientName)
                .map(text)
                .unwrap_or_default()
                .into();
            let client = Client {
                name,
                cols: size(Field::ClientWidth),
                rows: size(Field::ClientHeight),
            };
            model.edit(session, |s: &mut Session| s.clients.push(client));
        }
    }
    /// One complete driving snapshot replaces the prior topology on one model turn.
    pub(super) fn reply(&mut self, model: &mut Model, query: Query, lines: &[u8], out: &mut Vec<Out>) -> Result<(), crate::Error> {
        if !query.snapshot { self.rows(model, query, lines); return Ok(()); }
        let last = query.last;
        if let Some(snapshot) = &mut self.snapshot { snapshot.push((query, lines.to_vec())); }
        if !last { return Ok(()); }
        let Some(snapshot) = self.snapshot.take() else { self.asking = false; self.snapshot(out); return Ok(()); };
        let current = snapshot.iter().find(|(query, _)| query.scope == Scope::Current)
            .and_then(|(query, lines)| simd::splitn(lines, usize::MAX, b'\n').skip(1).next().map(|line| Record::new(&query.fields, line)))
            .ok_or(crate::Error::Malformed)?;
        let session = current.get(Field::SessionId).ok_or(crate::Error::Malformed)?;
        let windows = snapshot.iter().find(|(query, _)| query.scope == Scope::Windows && query.fields.contains(&Some(Field::WindowLayout))).ok_or(crate::Error::Malformed)?;
        let panes = snapshot.iter().find(|(query, _)| query.scope == Scope::Panes).ok_or(crate::Error::Malformed)?;
        let panes = simd::splitn(&panes.1, usize::MAX, b'\n').skip(1).map(|line| Record::new(&panes.0.fields, line).get(Field::PaneId).map(<[u8]>::to_vec).ok_or(crate::Error::Malformed)).collect::<Result<std::collections::BTreeSet<_>, _>>()?;
        let mut selected = false;
        let mut coherent = true;
        for line in simd::splitn(&windows.1, usize::MAX, b'\n').skip(1) {
            let record = Record::new(&windows.0.fields, line);
            let mut full = std::collections::BTreeSet::new();
            for field in [Field::WindowLayout, Field::WindowVisibleLayout] {
                let mut leaves = std::collections::BTreeSet::new();
                let mut unique = true;
                super::layout::parse(record.get(field).ok_or(crate::Error::Malformed)?, &mut |number| {
                    unique &= leaves.insert(format!("%{number}").into_bytes());
                    Some(u16::try_from(leaves.len()).unwrap_or_default())
                })?;
                if !unique || leaves.len() > usize::from(u16::MAX) { return Err(crate::Error::Malformed); }
                coherent &= leaves.is_subset(&panes) && (field != Field::WindowVisibleLayout || leaves.is_subset(&full));
                if field == Field::WindowLayout { full = leaves; }
            }
            if record.get(Field::WindowId) == current.get(Field::WindowId) {
                selected = current.get(Field::PaneId).is_some_and(|pane| full.contains(pane));
            }
        }
        if !coherent || !selected || self.changing.as_ref().is_some_and(|(id, _)| id.as_bytes() != session) {
            self.asking = false; self.snapshot(out); return Ok(());
        }
        if let Some((id, text)) = self.changing.take() { self.session(model, &id, text); }
        self.read = snapshot[0].0.line;
        for (query, lines) in snapshot { self.rows(model, query, &lines); }
        self.asking = false;
        for line in std::mem::take(&mut self.early) {
            if Self::invalidates(&line) { self.stale = true; } else { self.receive(model, crate::Channel::Control, &line, out)?; }
        }
        if self.stale { self.snapshot(out); }
        Ok(())
    }
    fn rows(&mut self, model: &mut Model, query: Query, lines: &[u8]) {
        if query.scope == Scope::Windows && let Some((_, target)) = &query.target {
            let target = target.strip_prefix(b"=").unwrap_or(target);
            let ours = self.session.is_some_and(|session| {
                self.keys.key(session).map(str::as_bytes) == Some(target)
                    || model.node(session).is_some_and(|node| matches!(&node.body, crate::Body::Session(s) if s.name.as_bytes() == target))
            });
            if !ours {
                return;
            }
        }
        if let Some(session) = self.session.filter(|_| query.scope == Scope::Clients) {
            model.edit(session, |s: &mut Session| s.clients.clear());
        }
        let mut seen = Vec::new();
        for line in simd::splitn(lines, usize::MAX, b'\n').skip(1) {
            let mut record = Record::new(&query.fields, line);
            if query.scope == Scope::Some && let Some((field, value)) = &query.target {
                record.set(*field, value);
            }
            self.record(model, query.scope, &record, &mut seen);
        }
        // A whole list: what it does not name is gone.
        let kind = match query.scope {
            Scope::Windows if query.complete => Some(true),
            Scope::Panes if query.complete => Some(false),
            _ => None,
        };
        if let (Some(windows), Some(session)) = (kind, self.session) {
            let gone: Vec<Id> = (self.keys.ids())
                .filter(|(key, id)| {
                    key.starts_with(if windows { '@' } else { '%' }) && !seen.contains(id)
                })
                .map(|(_, id)| id)
                .collect();
            if !gone.is_empty() {
                for id in gone {
                    if windows {
                        self.forget(model, id);
                    } else {
                        model.remove(id);
                    }
                }
                self.prune(model);
            }
            if windows {
                model.set(session, |s: &mut Session| &mut s.windows, &seen[..]);
            }
        }
    }
}
