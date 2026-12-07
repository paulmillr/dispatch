//! Reconcile all panes of each source without overlapping a pane's retired and replacement IO.
use super::{Event, Host, Phase, Port, Spec};
use crate::{Body, Id, control::Context};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub struct Set {
    next: u64,
    plans: BTreeMap<Id, Spec>,
    current: BTreeMap<Id, u64>,
    ports: BTreeMap<u64, Port>,
    after: BTreeMap<Id, u64>,
}

impl Set {
    /// Complete desired pane inventory for one source; other sources are unchanged.
    pub fn set<T, E: From<Host>>(
        &mut self,
        now: u64,
        source: u64,
        specs: Vec<Spec>,
        state: &mut impl Context<T, E>,
    ) {
        let mut changed: BTreeSet<_> = self
            .plans
            .iter()
            .filter(|(_, s)| s.source == source)
            .map(|(pane, _)| *pane)
            .collect();
        self.plans.retain(|_, s| s.source != source);
        let mut seen = BTreeSet::new();
        for spec in specs {
            assert_eq!(spec.source, source, "observation source changed");
            assert!(seen.insert(spec.pane), "duplicate observation pane");
            assert!(
                !self.plans.contains_key(&spec.pane),
                "observation pane belongs to another source"
            );
            changed.insert(spec.pane);
            self.plans.insert(spec.pane, spec);
        }
        for pane in changed {
            self.drive(now, pane, state);
        }
    }

    /// Route one resource event without scanning unrelated panes.
    pub fn advance<T, E: From<Host>>(
        &mut self,
        now: u64,
        watch: u64,
        event: Event,
        state: &mut impl Context<T, E>,
    ) {
        let Some(port) = self.ports.get_mut(&watch) else {
            assert!(
                !matches!(event, Event::Result { .. }),
                "unknown observation lifetime result"
            );
            return;
        };
        let pane = port.spec.pane;
        port.advance(now, event, state);
        self.drive(now, pane, state);
    }

    pub fn data(&self, watch: u64, token: u64) -> &[u8] {
        self.ports
            .get(&watch)
            .expect("unknown observation lifetime write")
            .data(token)
    }

    /// A single watch can also receive Tick through advance when its own Wake fires.
    pub fn tick<T, E: From<Host>>(&mut self, now: u64, state: &mut impl Context<T, E>) {
        let watches: Vec<_> = self.ports.keys().copied().collect();
        for watch in watches {
            self.advance(now, watch, Event::Tick, state);
        }
    }

    pub fn end<T, E: From<Host>>(&mut self, now: u64, state: &mut impl Context<T, E>) {
        self.plans.clear();
        let panes: Vec<_> = self.current.keys().copied().collect();
        for pane in panes {
            self.drive(now, pane, state);
        }
    }

    pub fn settled(&self) -> bool {
        self.plans.is_empty() && self.ports.is_empty()
    }

    fn drive<T, E: From<Host>>(&mut self, now: u64, pane: Id, state: &mut impl Context<T, E>) {
        if !matches!(
            state.model().node(pane).map(|n| &n.body),
            Some(Body::Pane(_))
        ) {
            self.plans.remove(&pane);
            self.after.remove(&pane);
        }
        if let Some(watch) = self.current.get(&pane).copied() {
            let port = self
                .ports
                .get_mut(&watch)
                .expect("current observation lifetime missing");
            if self.plans.get(&pane) != Some(&port.spec) && port.phase != Phase::Ended {
                port.advance(now, Event::End, state);
            }
            self.after
                .entry(pane)
                .and_modify(|after| *after = (*after).max(port.after))
                .or_insert(port.after);
            if port.settled() {
                self.ports.remove(&watch);
                self.current.remove(&pane);
            }
        }
        if !self.current.contains_key(&pane)
            && let Some(spec) = self.plans.get(&pane)
        {
            self.next = self
                .next
                .checked_add(1)
                .expect("observation lifetime counter exhausted");
            let port = Port::start(
                self.next,
                spec.clone(),
                now,
                self.after.get(&pane).copied().unwrap_or(0),
                state,
            );
            self.current.insert(pane, self.next);
            self.ports.insert(self.next, port);
        }
        if !self.current.contains_key(&pane) && state.model().node(pane).is_none() {
            self.after.remove(&pane);
        }
    }
}
