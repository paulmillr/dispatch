//! The chat list a client has open, told at most once per `WINDOW` per chat (0.1.9 helper/core/src/helper/activity.rs,
//! `agents.activity`: one notification per terminal per window), carried onto ours: the list stays the pushed state
//! object (mosh.md:126, 441), each row of it held while its chat's window runs.
use messages::api;
use std::collections::BTreeMap;

/// The shortest time between two changes of one chat's row a client is told (0.1.9 activity.rs WINDOW).
pub(super) const WINDOW: u64 = 500;

/// What one client was told of each chat's row, and when.
#[derive(Default)]
pub(super) struct Window { told: BTreeMap<u32, (api::ChatRow, Option<i64>, u64)> }

impl Window {
    /// The list this client is told at `now` of `list` as it is, and when a row held back is due (None: none held).
    /// A chat new to this client, or gone, is told at once; a changed row once its window from the last telling ended,
    /// as it is then (a change undone meanwhile is not told). A change of its time alone is none.
    #[cfg(test)]
    pub(super) fn tell(&mut self,list:api::ChatList,now:u64)->(api::ChatList,Option<u64>){self.tell_started(list,now,&BTreeMap::new())}
    pub(super) fn tell_started(&mut self, list: api::ChatList, now: u64, starts:&BTreeMap<u32,Option<i64>>) -> (api::ChatList, Option<u64>) {
        let mut told = BTreeMap::new();
        let mut due: Option<u64> = None;
        let chats = list.chats.into_iter().map(|row| {
            let started=starts.get(&row.chat).copied().flatten();
            let (shown, kept_start, at) = match self.told.remove(&row.chat) {
                // Only a newer record (no answer: a tool result) moved: not what the row shows (0.1.9 Overview::differs).
                Some((old, before, at)) if before==started && old == api::ChatRow { time_ms: old.time_ms, ..row.clone() } => (old, before, at),
                Some((old, before, at)) if now < at + WINDOW => { due = Some(due.map_or(at + WINDOW, |due| due.min(at + WINDOW))); (old, before, at) }
                _ => (row, started, now),
            };
            told.insert(shown.chat, (shown.clone(), kept_start, at));
            shown
        }).collect();
        self.told = told;
        (api::ChatList { chats }, due)
    }
}

#[cfg(test)]
#[path = "window.test.rs"]
mod tests;
