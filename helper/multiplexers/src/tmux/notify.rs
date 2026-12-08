//! Notifications: tmux telling what changed, as it happens.
use super::format::{Field, Record};
use super::{Scope, Tmux};
use crate::{Adapter, Backend, Body, Channel, Error, Model, Out, Session, Window, simd};

impl Tmux {
    pub(super) fn invalidates(line: &[u8]) -> bool {
        ["%window", "%unlinked-window", "%layout-change", "%session", "%pane-mode-changed", "%subscription-changed", "%client-session-changed", "%client-detached"]
            .iter().any(|prefix| line.starts_with(prefix.as_bytes()))
    }

    /// The client's session is now `id` (`$N`; anything else is not tmux's and changes nothing).
    pub(super) fn session(&mut self, model: &mut Model, id: &str, text: String) {
        if !super::identity(id, '$') {
            return;
        }
        if self.session.is_none() || self.keys.id(id) != self.session {
            if let Some(old) = self.session.take() {
                model.remove(old);
                self.prune(model);
            }
            let session = Body::Session(Session::default());
            let Some(session) = self.keys.bounded(model, id, super::NODES, || (id.to_owned(), session)) else { return };
            model.edit(self.backend, |backend: &mut Backend| {
                backend.sessions.push(session);
                backend.active = Some(session);
            });
            self.session = Some(session);
        }
        model.set(self.session.unwrap(), |s: &mut Session| &mut s.name, text);
    }

    /// `%verb id rest`.
    pub(super) fn notification(
        &mut self,
        model: &mut Model,
        line: &[u8],
        out: &mut Vec<Out>,
        boundary: &mut Option<super::drive::Boundary>,
    ) -> Result<(), Error> {
        let mut words = simd::splitn(line, 3, b' ');
        let (verb, id, rest) = (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        );
        let id = std::str::from_utf8(id).map_err(|_| Error::Malformed)?;
        let known = self.keys.id(id);
        let text = String::from_utf8_lossy(rest).into_owned();
        if self.drive && Self::invalidates(line) {
            if verb == b"%session-changed" { self.changing = Some((id.to_owned(), text)); }
            self.snapshot(out);
            return Ok(());
        }
        match verb {
            b"%extended-output" => {
                let data = simd::splitn(rest, 3, b' ').nth(2).ok_or(Error::Malformed)?;
                let pane = self.pane(model, id).ok_or(Error::Malformed)?;
                simd::unescape(data, model.output(pane))?;
            }
            b"%layout-change" => {
                let window = self.window(model, id).ok_or(Error::Malformed)?;
                let mut parts = simd::splitn(rest, usize::MAX, b' ');
                let (full, visible) = (
                    parts.next().ok_or(Error::Malformed)?,
                    parts.next().ok_or(Error::Malformed)?,
                );
                self.layout(model, window, full, visible)?;
                Self::flags(model, window, parts.next().unwrap_or_default());
            }
            b"%window-add" => {
                self.window(model, id).ok_or(Error::Malformed)?;
            }
            b"%unlinked-window-close" => {
                if let Some(window) = known {
                    self.forget(model, window);
                }
            }
            b"%window-renamed" | b"%unlinked-window-renamed" => {
                if let Some(window) = known {
                    model.set(window, |w: &mut Window| &mut w.name, text);
                }
            }
            b"%window-pane-changed" => {
                if !self.drive && let (Some(window), Some(pane)) = (known, self.keys.id(&text)) {
                    self.active(model, window, pane);
                }
            }
            b"%session-window-changed" => {
                if !self.drive && let (Some(session), Some(window)) = (
                    known.filter(|id| Some(*id) == self.session),
                    self.keys.id(&text),
                ) {
                    model.set(session, |s: &mut Session| &mut s.active, Some(window));
                }
            }
            b"%session-changed" => {
                if self.drive {
                    self.changing = Some((id.to_owned(), text));
                } else {
                    self.session(model, id, text);
                    for line in std::mem::take(&mut self.early) { self.receive(model, Channel::Control, &line, out)?; }
                }
            }
            b"%session-renamed" => {
                if let Some(session) = known.filter(|id| Some(*id) == self.session) {
                    self.groups.native_name = Some(text.clone());
                    model.set(session, |s: &mut Session| &mut s.name, text);
                    // Its space follows the name it was given (or its folder again, for a number).
                    self.group(model);
                }
            }
            // `%subscription-changed name $session @window index %pane : value`, `-` for none.
            b"%subscription-changed" => {
                let at = line
                    .windows(3)
                    .position(|w| w == b" : ")
                    .ok_or(Error::Malformed)?;
                let Some(query) = self.subscriptions.get(id).cloned() else {
                    return Ok(());
                };
                let ids: Vec<&[u8]> = simd::splitn(&line[..at], usize::MAX, b' ').collect();
                let mut record = Record::new(&query.fields, &line[at + 3..]);
                for (field, value) in [(Field::WindowId, ids.get(3)), (Field::PaneId, ids.get(5))] {
                    if let Some(value) = value.filter(|value| **value != b"-") {
                        record.set(field, value);
                    }
                }
                self.record(model, Scope::Some, &record, &mut Vec::new());
            }

            b"%client-session-changed" | b"%client-detached" if !self.drive => self.snapshot(out),
            b"%exit" => {
                *boundary = Some(super::drive::Boundary::End);
                self.end(model);
            }
            _ => {}
        }
        Ok(())
    }
}
