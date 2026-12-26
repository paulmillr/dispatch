//! Shared UDP ask-mode `protocol/state` helpers across parts (`git`, `mux`, `pty`, `files`, `chat`).
#[cfg(feature = "local")]
use crate::surface::Out;
#[cfg(feature = "local")]
use messages::api::Envelope;
use messages::api::{self, Outcome};
use state::{Object as _, Replica};
use std::collections::BTreeMap;

/// Validates a host-reported version against `pty::POSITION`.
pub(crate) fn hosted_version(version: u64) -> Result<(), String> {
    if version < super::pty::POSITION { Ok(()) } else { Err(format!("version {version} is out of range")) }
}

/// Validates a host-reported state root (version and chunk count bound).
pub(crate) fn hosted_root(root: &api::StateRoot, max_chunks: u64) -> Result<(), String> {
    hosted_version(root.version)?;
    if root.count > max_chunks { return Err("chunk count is out of range".into()) }
    Ok(())
}

/// Validates a host-reported state chunk (chunk payload length and index bound).
pub(crate) fn hosted_chunk(chunk: &api::StateChunk, max_chunks: u64) -> Result<(), String> {
    if chunk.data.len() > state::CHUNK || chunk.index >= max_chunks {
        return Err("chunk is out of range".into());
    }
    Ok(())
}

/// Drops queued notifications for `part` whose matched object equals `object`.
#[cfg(feature = "local")]
pub(crate) fn discard_object(part: u16, object: u32, out: &mut Out, match_object: impl Fn(api::Notify) -> Option<u32>) {
    out.envelopes.retain(|e| {
        let Envelope::Notify(n) = e else { return true };
        if n.part != part { return true }
        let Some(note) = api::Notify::read(n.part, n.notify, &n.data) else { return true };
        match_object(note) != Some(object)
    });
}

/// A remote open's replica and bounded recovery request queue (`RECOVERIES`).
pub(crate) struct AskHost<K, E = ()> {
    pub key: K,
    pub replica: Replica,
    pub paused: bool,
    pending: usize,
    queued: Option<state::Command>,
    pub extra: E,
}

/// Outcome of applying a state piece to an `AskHost`.
pub(crate) struct Applied {
    pub newly_gone: bool,
    pub bytes: Option<Vec<u8>>,
}

/// Shared remote host table and recovery-call queue for ask-mode `protocol/state` receivers (`git`, `mux`).
pub(crate) struct AskHosts<K, E = ()> {
    pub hosts: BTreeMap<(u64, u32), AskHost<K, E>>,
    pub requests: BTreeMap<u64, (u64, u32)>,
}

impl<K, E> Default for AskHosts<K, E> {
    fn default() -> Self {
        Self { hosts: BTreeMap::new(), requests: BTreeMap::new() }
    }
}

impl<K, E: Default> AskHosts<K, E> {
    pub fn open(&mut self, id: (u64, u32), key: K) {
        self.close(id);
        self.hosts.insert(id, AskHost { key, replica: Replica::default(), paused: false, pending: 0, queued: None, extra: E::default() });
    }
}

impl<K, E> AskHosts<K, E> {
    pub fn close(&mut self, id: (u64, u32)) {
        self.hosts.remove(&id);
        self.requests.retain(|_, target| *target != id);
    }

    pub fn set_paused(&mut self, id: (u64, u32), paused: bool) {
        if let Some(h) = self.hosts.get_mut(&id) {
            h.paused = paused;
            if paused {
                (h.pending, h.queued) = (0, None);
                self.requests.retain(|_, target| *target != id);
            }
        }
    }

    pub fn is_paused(&self, id: (u64, u32)) -> bool {
        self.hosts.get(&id).is_some_and(|h| h.paused)
    }

    /// Handles a recovery call `Result`; returns `true` when `call` belonged to this table.
    pub fn result(
        &mut self,
        route: u64,
        r: &api::EnvelopeResult,
        label: &str,
        request: impl Fn(state::Command) -> api::Command,
        mut call: impl FnMut(u64, u16, Vec<u8>) -> u64,
    ) -> bool {
        let Some(id) = self.requests.remove(&r.call) else { return false };
        assert_eq!(route, id.0, "a {label} recovery result came on its host's route");
        if !matches!(r.outcome, Outcome::Ok(_)) {
            self.close(id);
        } else if let Some(h) = self.hosts.get_mut(&id) {
            h.pending = h.pending.saturating_sub(1);
            if let Some(command) = h.queued.take() {
                let command = request(command);
                let num = call(route, command.id().1, command.encoded());
                h.pending += 1;
                self.requests.insert(num, id);
            }
        }
        true
    }

    /// Applies an incoming state piece for `(route, piece.object())`, queueing/sending any recovery reply.
    pub fn apply(
        &mut self,
        route: u64,
        piece: state::Notify,
        request: impl Fn(state::Command) -> api::Command,
        mut call: impl FnMut(u64, u16, Vec<u8>) -> u64,
    ) -> Option<Applied> {
        let object = piece.object();
        let gone = matches!(piece, state::Notify::Gone(_));
        let h = self.hosts.get_mut(&(route, object))?;
        if h.paused { return None }
        let was = h.replica.gone();
        let complete = h.replica.apply(piece);
        if let Some(command) = h.replica.reply(object) {
            if h.pending >= crate::relay::RECOVERIES {
                h.queued = Some(command);
            } else {
                let command = request(command);
                let num = call(route, command.id().1, command.encoded());
                h.pending += 1;
                self.requests.insert(num, (route, object));
            }
        }
        let bytes = complete.then(|| h.replica.state().expect("a completed replica has its value").bytes());
        Some(Applied { newly_gone: gone && !was && h.replica.gone(), bytes })
    }

    pub fn route_ended(&mut self, route: u64) {
        self.hosts.retain(|(r, _), _| *r != route);
        self.requests.retain(|_, (r, _)| *r != route);
    }

    pub fn clear(&mut self) {
        self.hosts.clear();
        self.requests.clear();
    }
}
