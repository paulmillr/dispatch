//! Copy archives held by one helper, across its client adapters. Policy runs on the reactor; the existing
//! native worker owns creating and removing each file. Its generated result is also the replay's input here.
use messages::api::{self, Call, commands};
use std::{cell::RefCell, collections::{BTreeMap, VecDeque}, path::Path, rc::Rc};

pub(super) const TRANSFER: usize = 64;
const EXPIRED: usize = 8;
pub(crate) type Shared = Rc<RefCell<Packs>>;

pub(super) struct Budget {
    pub client: usize,
    pub helper: usize,
    pub client_bytes: u64,
    pub helper_bytes: u64,
    /// Logical reactor milliseconds, including the time between reads.
    pub idle: u64,
}
impl Default for Budget {
    fn default() -> Self { Self { client: 2, helper: 8, client_bytes: 64 << 30,
        helper_bytes: 128 << 30, idle: 10 * 60 * 1000 } }
}

struct State { path: Option<Vec<u8>>, size: u64, used: Option<u64>, running: bool, removing: bool }
#[derive(Default)]
pub(crate) struct Packs {
    pub(super) budget: Budget,
    states: BTreeMap<(u64, String), State>,
    expired: VecDeque<Vec<u8>>,
}
impl Packs {
    fn held(&self, client: Option<u64>) -> (usize, u64) {
        self.states.iter().filter(|((id,_),_)| client.is_none_or(|client| *id == client))
            .fold((0,0), |(count,bytes),(_,state)| (count+1,bytes.saturating_add(state.size)))
    }
}
enum Operation { Pack(String), Drop(String) }
pub(super) struct Client { id: u64, shared: Shared, pending: BTreeMap<u64, Operation> }
impl Client {
    pub fn new(id: u64, shared: Shared) -> Self { Self { id, shared, pending: BTreeMap::new() } }
    #[cfg(test)]
    pub(super) fn owner(&self) -> u64 { self.id }

    /// As upstream's pack gate: one archive is built at a time, against the shared remaining byte budget.
    pub fn pack(&mut self, transfer: &str) -> Result<u64, String> {
        if transfer.is_empty() || transfer.len() > TRANSFER { return Err("invalid_request: invalid transfer id".into()); }
        let mut packs = self.shared.borrow_mut();
        let key = (self.id, transfer.to_owned());
        if packs.states.contains_key(&key) { return Err("invalid_request: transfer already exists".into()); }
        if packs.states.values().any(|state| state.running) {
            return Err("busy: a copy archive is being packed".into());
        }
        let ((count,bytes),(total,all)) = (packs.held(Some(self.id)), packs.held(None));
        let limits = &packs.budget;
        if count >= limits.client {
            return Err(format!("limit: this connection already keeps {count} copy archives on the helper; wait for the current copy to finish"));
        }
        if total >= limits.helper { return Err(format!("busy: the helper already keeps {total} copy archives for its clients")); }
        if bytes >= limits.client_bytes { return Err("limit: this connection's copy archives have reached their byte budget".into()); }
        if all >= limits.helper_bytes { return Err("limit: the helper's copy archives have reached their byte budget".into()); }
        let budget = (limits.client_bytes-bytes).min(limits.helper_bytes-all);
        packs.states.insert(key, State { path: None, size: 0, used: None, running: true, removing: false });
        Ok(budget)
    }
    pub fn packed(&mut self, call: u64, transfer: String) { self.pending.insert(call, Operation::Pack(transfer)); }
    pub fn dropping(&mut self, transfer: &str) -> Result<(), String> {
        let mut packs = self.shared.borrow_mut();
        if let Some(state) = packs.states.get_mut(&(self.id,transfer.to_owned())) {
            state.removing = true;
        } else if packs.states.keys().any(|(_,held)| held == transfer) {
            return Err("invalid_request: another connection's copy archive".into());
        }
        Ok(())
    }
    pub fn dropped(&mut self, call: u64, transfer: String) { self.pending.insert(call, Operation::Drop(transfer)); }
    /// A cancelled job that never reached the worker has no completion to release its reservation.
    pub fn cancelled(&mut self, call: u64, now: u64) {
        let Some(operation)=self.pending.remove(&call) else{return};
        let mut packs=self.shared.borrow_mut();
        match operation {
            Operation::Pack(transfer)=>{let key=(self.id,transfer);if let Some(state)=packs.states.get_mut(&key){state.running=false;}if packs.states.get(&key).is_some_and(|state|!state.removing){packs.states.remove(&key);}},
            Operation::Drop(transfer)=>{if let Some(state)=packs.states.get_mut(&(self.id,transfer)){state.removing=false;if state.path.is_some(){state.used=Some(now);}}},
        }
    }
    pub fn completed(&mut self, call: u64, result: Result<&[u8], &str>, now: u64) {
        let Some(operation) = self.pending.remove(&call) else { return };
        let mut packs = self.shared.borrow_mut();
        match operation {
            Operation::Pack(transfer) => {
                let key = (self.id,transfer);
                if let Some(state)=packs.states.get_mut(&key){state.running=false;}
                match result {
                    Ok(bytes) => {
                        let packed = commands::FilesPack::read_result(bytes).expect("a pack returns its generated result");
                        let state = packs.states.get_mut(&key).expect("an admitted pack keeps its reservation");
                        state.path = Some(packed.archive); state.size = packed.size; state.used = Some(now);
                    }
                    Err(_) => { if packs.states.get(&key).is_some_and(|state| !state.removing) { packs.states.remove(&key); } }
                }
            }
            Operation::Drop(transfer) => {
                let key = (self.id,transfer);
                match result {
                    Ok(_) => { packs.states.remove(&key); }
                    Err(_) => {
                        if packs.states.get(&key).is_some_and(|state|state.path.is_none()&&!state.running) { packs.states.remove(&key); }
                        else if let Some(state) = packs.states.get_mut(&key) { state.removing = false; state.used = Some(now); }
                    },
                }
            }
        }
    }
    pub fn touch(&mut self, path: &Path, now: u64) {
        let mut packs = self.shared.borrow_mut();
        if let Some(state) = packs.states.values_mut().find(|state| state.path.as_deref() == Some(path.as_os_str().as_encoded_bytes()) && !state.removing) {
            state.used = Some(now);
        }
    }
    pub fn read_error(&self, path: &Path, error: String) -> String {
        let packs = self.shared.borrow();
        if error.starts_with("not_found:") && packs.expired.iter().any(|expired| expired == path.as_os_str().as_encoded_bytes()) {
            let minutes = packs.budget.idle.div_ceil(60_000);
            format!("limit: the helper removed the copy archive after {minutes} minutes without a read; copy again")
        } else { error }
    }
    pub fn deadline(&self) -> Option<u64> {
        let packs = self.shared.borrow();
        packs.states.iter().filter(|((id,_),state)| *id == self.id && !state.removing)
            .filter_map(|(_,state)| state.used.map(|used| used.saturating_add(packs.budget.idle))).min()
    }
    pub fn expire(&mut self, now: u64) -> Vec<String> {
        let mut packs = self.shared.borrow_mut();
        let idle = packs.budget.idle;
        let due = packs.states.iter().filter(|((id,_),state)| *id == self.id && !state.removing
            && state.used.is_some_and(|used| now >= used.saturating_add(idle)))
            .map(|(key,_)| key.clone()).collect::<Vec<_>>();
        let mut transfers = Vec::new();
        for key in due {
            let state = packs.states.get_mut(&key).expect("an expired archive is still held");
            state.removing = true;
            let path = state.path.clone();
            if let Some(path) = path {
                if packs.expired.len() == EXPIRED { packs.expired.pop_front(); }
                packs.expired.push_back(path);
            }
            transfers.push(key.1);
        }
        transfers
    }
    /// Physical cleanup has finished; a departure never drops another adapter's archives.
    pub fn closed(&mut self) {
        self.pending.clear();
        self.shared.borrow_mut().states.retain(|(client,_),_| *client != self.id);
    }
}
