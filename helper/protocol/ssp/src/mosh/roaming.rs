//! The address-aware client adapter. Socket and resolver work stays with the caller; `route` is shared with other
//! protocols using the same authenticated datagram layer.

use super::{Client, Drop, Screen};
use crate::{roam::{Config, Roam}, sync::Status};

pub struct Roaming<S, A> {
    client: Client<S>,
    pub route: Roam<A>,
}

impl<S: Screen> Client<S> {
    /// Retain the bootstrap name for roaming; `None` means a literal address. Existing and observed clients both fit.
    pub fn roaming<A: Clone + Eq>(self, name: Option<String>, peer: A, config: Config, now: u64) -> Roaming<S, A> {
        Roaming { client: self, route: Roam::new(config, name, peer, now) }
    }
}

impl<S: Screen, A: Clone + Eq> Roaming<S, A> {
    /// Fresh authentication counts even when the datagram completes no message or its upper layer is malformed.
    pub fn receive(&mut self, now: u64, from: A, congested: bool, datagram: &[u8]) -> Result<bool, Drop> {
        let before = self.client.counts().next;
        let result = self.client.receive(now, congested, datagram);
        self.route.receive(now, &from, self.client.counts().next != before);
        result
    }

    /// Earlier of the send and resolver deadlines. A closed session performs no further lookup work.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        if matches!(self.client.status(now), Status::Closed { .. }) { return None; }
        [self.client.deadline(now), self.route.deadline()].into_iter().flatten().min()
    }
}

impl<S, A> std::ops::Deref for Roaming<S, A> {
    type Target = Client<S>;
    fn deref(&self) -> &Self::Target { &self.client }
}

impl<S, A> std::ops::DerefMut for Roaming<S, A> {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.client }
}
