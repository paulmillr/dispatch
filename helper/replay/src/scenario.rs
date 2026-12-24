//! The same app workload drives real recording and network replays. It waits for actual state, never for a guessed
//! transport delay. Its generated calls and whole replies are independently compared with the source capture.
use messages::api::{self, Call, Envelope, EnvelopeCall, Outcome, commands};
use std::{collections::{BTreeMap, BTreeSet}, fs, io, path::{Path, PathBuf}};

pub const FILE: &[u8] = b"A file read by the real helper.\n";
fn call<C: Call>(id: u64, params: Vec<u8>) -> Envelope {
    Envelope::Call(EnvelopeCall { route: 1, call: id, part: C::PART, command: C::ID, params })
}
// The fixture's seq rows are ASCII digits with erased/space tails, never terminal cell markers for clusters.
fn number(line: &api::PtyLine) -> Option<u32> {
    let end = line.text.iter().position(|b| !b.is_ascii_digit()).unwrap_or(line.text.len());
    if end==0 || !line.text[end..].iter().all(|b|matches!(b,0|b' ')) { return None }
    std::str::from_utf8(&line.text[..end]).ok()?.parse().ok()
}
#[derive(Debug, PartialEq)]
enum Stage { Bulk, History, Grow, Restore, Scroll, Follow, Alt, Normal, Done }

pub struct Scenario {
    root: PathBuf, pending: Vec<Envelope>, scheduled: BTreeMap<u64,Vec<Envelope>>,
    backend: Option<u16>, pane: Option<u16>, typed: bool, burst: bool, file: bool, git: bool,
    stage: Stage, top: u64, live: api::PtyState,
    tail: Vec<api::PtyLine>,
    pub pages: BTreeMap<u32,Option<api::PtyHistory>>,
    pub issued: BTreeMap<u64,u64>, pub answers: BTreeMap<u64,u64>,
    pub rows: BTreeSet<u32>, pub done: Option<u64>,
    pub milestones: BTreeMap<&'static str,(u64,u64)>,
}
impl Scenario {
    pub fn new(root: &Path) -> Self {
        Self { root: root.into(), pending: vec![call::<commands::MuxOpen>(1, api::MuxOpenParams { features:None,object:1,key:api::MuxKey::Backends }.encoded())],
            scheduled: BTreeMap::new(), backend: None, pane: None, typed: false, burst: false, file: false, git: false,
            stage: Stage::Bulk, top: 0, live: Default::default(), tail: Vec::new(), pages: BTreeMap::new(), issued: BTreeMap::new(), answers: BTreeMap::new(), rows: BTreeSet::new(), done: None, milestones: BTreeMap::new() }
    }
    pub fn input(&mut self, now: u64) -> Vec<Envelope> {
        for at in self.scheduled.keys().copied().take_while(|at| *at <= now).collect::<Vec<_>>() {
            self.pending.extend(self.scheduled.remove(&at).unwrap());
        }
        let input = std::mem::take(&mut self.pending);
        for item in &input {
            let Envelope::Call(call) = item else { unreachable!("scenario issues calls") };
            assert!(self.issued.insert(call.call,now).is_none(), "scenario call ids are unique");
        }
        input
    }
    pub fn deadline(&self, now: u64) -> Option<u64> {
        if !self.pending.is_empty() { Some(now) } else { self.scheduled.first_key_value().map(|(&at,_)| at) }
    }
    pub fn observe(&mut self, now: u64, output: &[Envelope]) -> io::Result<()> {
        for item in output {
            match item {
                Envelope::Result(result) => {
                    let Outcome::Ok(bytes) = &result.outcome else { return Err(io::Error::other(format!("scenario call {} failed: {:?}",result.call,result.outcome))) };
                    assert!(self.issued.contains_key(&result.call), "scenario observes its own calls");
                    assert!(self.answers.insert(result.call,now).is_none(), "scenario answers once");
                    match result.call {
                12 => self.pending.push(call::<commands::MuxCreate>(2, api::MuxCreateParams { parent:self.backend.unwrap(),axis:None,wait:false,
                            directory:Some(self.root.join("project").into_os_string().into_encoded_bytes()),command:Some("exec /bin/sh -i".into()), login: None, detached: false, environment: None }.encoded())),
                        2 => {
                            let pane = commands::MuxCreate::read_result(bytes).ok_or_else(||io::Error::other("mux.create result does not read"))?.pane;
                            self.pane = Some(pane);
                            self.pending.extend([
                                call::<commands::PtyOpen>(3,api::PtyOpenParams { object:2,pane,grid:None,above:None }.encoded()),
                                call::<commands::GitOpen>(4,api::GitOpenParams { object:3,key:api::GitKey { root:self.root.join("project").into_os_string().into_encoded_bytes(),item:api::GitItem::Status } }.encoded()),
                                call::<commands::FilesRead>(5,api::FilesReadParams { object:4,path:self.root.join("project/readme").into_os_string().into_encoded_bytes(),..Default::default() }.encoded()),
                            ]);
                        }
                        3 if !self.typed => {
                            self.typed = true;
                            self.scheduled.entry(now+100).or_default().push(call::<commands::PtySend>(6,api::PtySendParams { object:2,bytes:b"printf 'typed input\\n'\n".to_vec() }.encoded()));
                        }
                        5 => {
                            let value = commands::FilesRead::read_result(bytes).ok_or_else(||io::Error::other("files.read result does not read"))?;
                            use std::os::unix::ffi::OsStringExt;
                            let path = PathBuf::from(std::ffi::OsString::from_vec(value.path));
                            if fs::read(path)? != FILE { return Err(io::Error::other("downloaded whole file differs")) }
                            self.file = true;
                        }
                        _ => {}
                    }
                }
                Envelope::Notify(note) => match api::Notify::read(note.part,note.notify,&note.data) {
                    Some(api::Notify::Mux(api::notify::Mux::Backends(value))) if self.backend.is_none() => {
                        if let Some(backend) = value.backends.backends.iter().find(|b| b.kind == api::MuxKind(0)) {
                            self.backend = Some(backend.id);
                            self.pending.push(call::<commands::MuxOpen>(12,api::MuxOpenParams { features: None, object:10,key:api::MuxKey::Backend(api::MuxKeyBackend { id:backend.id }) }.encoded()));
                        }
                    }
                    Some(api::Notify::Git(api::notify::Git::State(value))) if value.object == 3 => {
                        if value.error.is_some() || value.state.is_none() { return Err(io::Error::other("git status has no state")) }
                        self.git = true;
                    }
                    Some(api::Notify::Pty(api::notify::Pty::History(value))) => {
                        if let Some(page) = self.pages.get_mut(&value.object) {
                            if page.as_ref().is_some_and(|previous| previous != &value.history) { return Err(io::Error::other("an immutable history page changed")) }
                            for line in &value.history.lines { if let Some(number) = number(line) { self.rows.insert(number); } }
                            *page = Some(value.history);
                        }
                    }
                    Some(api::Notify::Pty(api::notify::Pty::State(value))) => {
                        if let Some(state) = value.state {
                            if value.object == 2 { self.live = state.clone(); }
                            else { continue }
                            for line in &state.lines {
                                let end = line.text.iter().rposition(|b| !matches!(b,0|b' ')).map_or(0,|i|i+1);
                                if value.object == 2 && self.issued.contains_key(&6) && &line.text[..end] == b"typed input" {
                                    self.milestones.entry("typed_view").or_insert((self.issued[&6],now));
                                }
                                if let Some(number) = number(line) { self.rows.insert(number); }
                            }
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        if !self.burst && self.milestones.contains_key("typed_view") {
            self.burst = true;
            self.scheduled.entry(now+400).or_default().push(call::<commands::PtySend>(7,api::PtySendParams { object:2,bytes:b"seq 1 20000\n".to_vec() }.encoded()));
        }
        match self.stage {
            Stage::Bulk if self.rows.contains(&20_000) => {
                if self.live.history_blocks.is_empty() { return Err(io::Error::other("burst produced no history pages")) }
                self.tail = self.live.lines.clone();
                for (index,range) in self.live.history_blocks.iter().enumerate() {
                    let object = 11+u32::try_from(index).unwrap();
                    self.pages.insert(object,None);
                    self.pending.push(call::<commands::PtyHistory>(15+index as u64,api::PtyHistoryParams { object,pane:self.pane.unwrap(),range:range.clone() }.encoded()));
                }
                self.stage = Stage::History;
            }
            Stage::History if self.pages.values().all(Option::is_some) => {
                let actual: Vec<_> = self.pages.values().flat_map(|page|&page.as_ref().unwrap().lines).chain(&self.tail).filter_map(number).collect();
                if actual != (1..=20_000).collect::<Vec<_>>() { return Err(io::Error::other(format!("ordered scrollback differs: {} of20000 numbered rows",actual.len()))) }
                self.saw("scrollback_ready",7,now);
                self.pending.push(call::<commands::MuxResize>(13,api::MuxResizeParams { node:self.pane.unwrap(),cols:100,rows:40 }.encoded()));
                self.stage = Stage::Grow;
            }
            Stage::Grow if (self.live.cols,self.live.rows) == (100,40) => {
                self.saw("grow_view",13,now);
                self.pending.push(call::<commands::MuxResize>(14,api::MuxResizeParams { node:self.pane.unwrap(),cols:80,rows:24 }.encoded()));
                self.stage = Stage::Restore;
            }
            Stage::Restore if (self.live.cols,self.live.rows) == (80,24) => {
                self.saw("restore_view",14,now);
                self.top = self.live.history_start;
                self.pending.push(call::<commands::PtyScroll>(10,api::PtyScrollParams { object:2,top:Some(self.top) }.encoded()));
                self.stage = Stage::Scroll;
            }
            Stage::Scroll if self.live.top == Some(self.top) => {
                self.saw("scroll_view",10,now);
                self.pending.push(call::<commands::PtyScroll>(11,api::PtyScrollParams { object:2,top:None }.encoded()));
                self.stage = Stage::Follow;
            }
            Stage::Follow if self.live.top.is_none() => {
                self.saw("follow_view",11,now);
                self.pending.push(call::<commands::PtySend>(8,api::PtySendParams { object:2,bytes:b"printf '\\033[?1049hALT SCREEN\\n'\n".to_vec() }.encoded()));
                self.stage = Stage::Alt;
            }
            Stage::Alt if self.live.flags.alt => {
                self.saw("alternate_view",8,now);
                self.pending.push(call::<commands::PtySend>(9,api::PtySendParams { object:2,bytes:b"printf '\\033[?1049l'\n".to_vec() }.encoded()));
                self.stage = Stage::Normal;
            }
            Stage::Normal if !self.live.flags.alt && self.file && self.git && self.answers.len() == self.issued.len() => {
                self.saw("primary_view",9,now);
                self.stage = Stage::Done; self.done = Some(now);
            }
            _ => {}
        }
        Ok(())
    }
    fn saw(&mut self, name: &'static str, call: u64, now: u64) { self.milestones.insert(name,(self.issued[&call],now)); }
    pub fn finish(&self) -> io::Result<()> {
        if self.stage != Stage::Done || self.answers.len() != self.issued.len() {
            return Err(io::Error::other(format!("scenario incomplete at {:?}: {}/{} replies, {}/{} history pages, {} rows",self.stage,self.answers.len(),self.issued.len(),self.pages.values().filter(|p|p.is_some()).count(),self.pages.len(),self.rows.len())))
        }
        Ok(())
    }
}
