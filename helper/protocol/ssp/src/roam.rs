//! Server roaming without I/O. Keep the bootstrap name (`None` for a literal), resolve after authenticated silence,
//! and copy ordinary sealed datagrams to the returned destinations. Only fresh authenticated replies move the peer.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Silence before the first lookup, milliseconds.
    pub silence: u64,
    /// Initial and maximum delay after a completed lookup, milliseconds; doubles until contact resumes.
    pub retry: (u64, u64),
    /// Maximum extra destinations alongside the current peer.
    pub probes: usize,
}

pub struct Roam<A> {
    config: Config,
    name: Option<String>,
    peer: A,
    probes: Vec<A>,
    due: u64,
    delay: u64,
    serial: u64,
    query: Option<u64>,
}

impl<A: Clone + Eq> Roam<A> {
    pub fn new(config: Config, name: Option<String>, peer: A, now: u64) -> Self {
        assert!(config.silence > 0 && config.retry.0 > 0 && config.retry.0 <= config.retry.1 && config.probes > 0,
            "invalid roaming policy");
        Self { config, name, peer, probes: Vec::new(), due: now.saturating_add(config.silence),
            delay: config.retry.0, serial: 0, query: None }
    }

    /// Next lookup time. No lookup while one is pending, or for a literal endpoint.
    pub fn deadline(&self) -> Option<u64> {
        (self.name.is_some() && self.query.is_none()).then_some(self.due)
    }

    /// Start an asynchronous lookup of this name; return its id with the answer, including an empty answer on error.
    pub fn resolve(&mut self, now: u64) -> Option<(u64, &str)> {
        if self.deadline().is_none_or(|due| now < due) { return None; }
        self.serial = self.serial.checked_add(1).expect("resolver generation exhausted");
        self.query = Some(self.serial);
        Some((self.serial, self.name.as_deref().unwrap()))
    }

    /// Finish the current query. Stale results after contact or a newer query are ignored. DNS never moves the peer.
    pub fn resolved(&mut self, now: u64, id: u64, answers: impl IntoIterator<Item = A>) {
        if self.query != Some(id) { return; }
        self.query = None;
        self.due = now.saturating_add(self.delay);
        self.delay = self.delay.saturating_mul(2).min(self.config.retry.1);
        for address in answers.into_iter().chain(std::mem::take(&mut self.probes)) {
            if address != self.peer && !self.probes.contains(&address) { self.probes.push(address); }
            if self.probes.len() == self.config.probes { break; }
        }
    }

    /// `fresh` means authenticated and newer than all previous datagrams. Replays and failed authentication are false.
    /// Returns whether the peer moved. Only destinations currently being probed, or the current peer, count as contact.
    pub fn receive(&mut self, now: u64, from: &A, fresh: bool) -> bool {
        if !fresh || (*from != self.peer && !self.probes.contains(from)) { return false; }
        let moved = *from != self.peer;
        if moved { self.peer = from.clone(); }
        self.probes.clear();
        self.query = None;
        self.delay = self.config.retry.0;
        self.due = now.saturating_add(self.config.silence);
        moved
    }

    pub fn peer(&self) -> &A { &self.peer }

    /// Send each already sealed datagram unchanged to all of these; do not seal separately per destination.
    pub fn destinations(&self) -> impl Iterator<Item = &A> {
        std::iter::once(&self.peer).chain(&self.probes)
    }
}

#[cfg(test)]
#[path = "roam.test.rs"]
mod tests;
