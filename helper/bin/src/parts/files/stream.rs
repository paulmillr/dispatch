//! Helper-to-helper file reads. File bytes stay on disk; the link's allowance admits each chunk before it is read.
use super::{PART, cache::{Cache, Spec, Ticket, Writer}, io::{Op, Ready}, work::Worker};
use crate::surface::{Class, Out};
use filestates::state::{Answer, Cached, Command, Disk, Notify, Object, Replica, Resend, Runs, CHUNK};
use messages::api::{self, Call, Envelope, Outcome, commands, notify};
use std::{collections::{BTreeMap, VecDeque}, io, os::fd::{AsRawFd, RawFd}, path::{Path, PathBuf}};

/// The largest file a host's read may declare (64 GiB, matching archive content limit and `state::disk::MAX_FILE`).
pub(crate) const SIZE: u64 = filestates::state::MAX_FILE;

struct Send { lease: u64, path: Vec<u8>, disk: Option<Disk>, resend: Resend, runs: Runs, at: u64, header: Option<Notify>, active: bool }
impl Send {
    fn announce(&self, object: u32) -> Notify {
        let Some(disk) = &self.disk else { return Notify::Gone(api::StateGone { object,version:self.lease.checked_add(1).expect("file version exhausted") }) };
        let Notify::Root(mut root) = disk.announce(object) else { unreachable!() };
        root.version = self.lease;
        Notify::Root(root)
    }
}
struct Receive {
    call: u64, own: u64, params: api::FilesReadParams, info: Option<api::FilesReadResult>,
    writer: Option<Writer>, replica: Option<Replica<Cached>>,
    // At most one tree group of the initial prefix, only while the cache opens.
    first: BTreeMap<u64, Vec<u8>>,
    gone: Option<api::StateGone>,
    /// Newest recovery command waiting while `RECOVERIES` probes are already in flight for this object.
    queued: Option<Command>,
}
impl Receive {
    fn before_cache(&mut self, piece: Notify) {
        if let Notify::Gone(gone) = &piece {
            if self.info.as_ref().and_then(|i| i.root.as_ref()).is_some_and(|r| r.version < gone.version) {
                self.gone = Some(gone.clone());
            }
            return;
        }
        let (Some(info), Notify::Chunk(chunk)) = (&self.info, piece) else { return };
        if chunk.index >= filestates::state::hash::FANOUT as u64 { return }
        let remaining = info.size.saturating_sub(chunk.index * CHUNK as u64);
        if remaining > 0 && chunk.data.len() == remaining.min(CHUNK as u64) as usize {
            self.first.insert(chunk.index, chunk.data);
        }
    }
}

#[cfg(test)]
#[path = "stream.lifecycle.test.rs"]
mod tests;
enum For { Source { object: u32, call: u64, lease: u64, path: Vec<u8>, revision: Option<api::FilesRevision> }, Open((u64,u32),u64), Finish((u64,u32),u64), Release(Option<(u64,u64)>) }
type Done = (Cache, io::Result<Ready>);

/// What a read's copy is of: its file, or the image a view shows (by its hash: no file has that path, a path is absolute).
pub(super) fn named(params: &api::FilesReadParams) -> Vec<u8> {
    params.blob.as_ref().map_or_else(|| params.path.clone(), |blob| blob.hash.clone())
}

pub struct Stream {
    closing: bool,
    joined:bool,
    close_error:Option<io::Error>,
    pub(super) io: std::sync::Arc<dyn super::source::Io>,
    completed: Option<(u64, super::work::Completion<Done>)>,
    /// A recorded worker owns execution; source-only replay owns its modeled due time.
    replay: bool,
    section:String,
    room: usize,
    timing: crate::timing::Timing,
    cache: Option<Cache>, worker: Option<Worker<Done>>, busy: Option<(u64, For)>,
    queue: VecDeque<(u64, For, Op)>,
    preparing: BTreeMap<u32, (u64,u64)>, send: BTreeMap<u32, Send>, receive: BTreeMap<(u64,u32), Receive>,
    stale: BTreeMap<(u64,u64), u32>, probes: BTreeMap<(u64,u64), u32>, retired: BTreeMap<(u64,u32),u64>, ready: VecDeque<u32>,
    leases: BTreeMap<Vec<u8>, Vec<u64>>, copies: BTreeMap<(u64,Vec<u8>), PathBuf>,
    progress: BTreeMap<(u64,u32), (u64,u64)>, again: bool,
}

impl Stream {
    pub fn new(root: &Path, io: std::sync::Arc<dyn super::source::Io>) -> io::Result<Self> {Self::with(root,io,Default::default(),"files/stream/worker".into())}
    pub fn with(root:&Path,io:std::sync::Arc<dyn super::source::Io>,tape:crate::tape::Tape,section:String)->io::Result<Self>{
        // Admission counts encoded envelopes, not the outer packet's encryption and framing. Helper-to-helper
        // pieces use route 0; use the largest object/index so every chunk fits before reading its file.
        let note = api::Notify::Files(notify::Files::Chunk(api::StateChunk { object: u32::MAX, index: u64::MAX, data: vec![0; CHUNK] }));
        let (part, notify) = note.id();
        let mut bytes = Vec::new();
        messages::wire::sized(&mut bytes, |out| Envelope::Notify(api::EnvelopeNotify { route: 0, part, notify, data: note.encoded() }).write(out));
        Ok(Self { closing:false,joined:false,close_error:None,replay:tape.replaying(),section:section.clone(), timing: Default::default(), room: bytes.len(), cache: Some(Cache::open(root, 0, io.clone())?), worker: Some(Worker::new(1,1,tape,section)?), busy: None,
            io,
            completed: None,
            queue: VecDeque::new(), preparing: BTreeMap::new(), send: BTreeMap::new(), receive: BTreeMap::new(),
            stale: BTreeMap::new(), probes: BTreeMap::new(), retired:BTreeMap::new(), ready:VecDeque::new(), leases: BTreeMap::new(), copies: BTreeMap::new(), progress: BTreeMap::new(), again: false })
    }

    pub fn timing(&mut self, timing: &crate::timing::Timing) { self.timing = timing.clone() }

    fn job(&mut self, who: For, op: Op) {
        self.queue.push_back((self.io.sequence(), who, op));
    }

    pub fn start(&mut self, call: u64, object: u32, version: u64, out: &mut Out) {
        self.stop(object,out);
        self.preparing.insert(object,(call,version));
    }

    #[cfg(feature = "local")]
    pub fn source(&mut self, call: u64, params: api::FilesReadParams, revision: api::FilesRevision) {
        let Some(&(owner,lease)) = self.preparing.get(&params.object) else { return };
        if owner != call { return }
        self.job(For::Source { object: params.object, call, lease, path: params.path.clone(), revision:Some(revision.clone()) }, Op::Source { path: params.path, revision, offset:params.offset, length:params.length, io:self.io.clone() });
    }

    /// An image a view shows (`params.blob`), as a file: named by its hash, without a revision (its bytes never change).
    #[cfg(feature = "local")]
    pub fn blob(&mut self, call: u64, params: api::FilesReadParams, bytes: std::sync::Arc<[u8]>) {
        let Some(&(owner,lease)) = self.preparing.get(&params.object) else { return };
        if owner != call { return }
        self.job(For::Source { object: params.object, call, lease, path: named(&params), revision: None }, Op::Blob { bytes, offset: params.offset, length: params.length });
    }

    /// Whether `params` releases the read `object` sends.
    pub fn leases(&self, object: u32, params: &api::FilesReleaseParams) -> bool {
        self.send.get(&object).is_some_and(|send| Some(send.lease) == params.lease && send.path == params.path)
    }

    pub fn active(&self, object: u32) -> bool { self.preparing.contains_key(&object) || self.send.contains_key(&object) }

    pub fn reject(&mut self, call: u64, why: &str, out: &mut Out) -> bool {
        let Some(object) = self.preparing.iter().find(|(_,p)|p.0 == call).map(|(&o,_)|o) else { return false };
        self.preparing.remove(&object); out.error(0,call,why); true
    }

    pub fn stop(&mut self, object: u32, out: &mut Out) {
        self.send.remove(&object);
        self.ready.retain(|o|*o != object);
        if let Some((call,_)) = self.preparing.remove(&object) { out.error(0,call,"file read replaced or cancelled"); }
    }

    pub fn stop_matching(&mut self, mut stop: impl FnMut(u32, &[u8]) -> bool, out: &mut Out) {
        let objects: Vec<u32> = self.send.iter().filter(|&(&object, s)| stop(object, &s.path)).map(|(&o, _)| o).collect();
        for object in objects { self.stop(object, out); }
        let preparing: Vec<u32> = self.preparing.keys().copied().filter(|&object| stop(object, &[])).collect();
        for object in preparing { self.stop(object, out); }
    }

    pub fn answer(&mut self, request: &Command, now: u64, out: &mut Out) -> bool {
        let object = request.object();
        if matches!(request, Command::Cancel(_)) && (self.preparing.contains_key(&object) || self.send.contains_key(&object)) {
            self.stop(object,out); return true;
        }
        let Some(send) = self.send.get_mut(&object) else { return false };
        self.timing.resend(&mut send.resend);
        if !send.resend.heard(request,now) { return true }
        match send.disk.as_ref().map_or_else(||Answer::Reply(send.announce(object)),|disk|disk.answer(request)) {
            Answer::Reply(piece) => send.header = Some(piece),
            Answer::Stream(runs) if !runs.is_empty() => { send.runs = runs; send.at = 0; send.header = Some(send.announce(object)); }
            Answer::Stream(_) => {
                send.runs.clear(); send.at = 0; send.header = None; send.active = false;
                self.ready.retain(|o| *o != object);
                return true;
            }
        }
        if let Some(Notify::Root(root)) = &mut send.header { root.version = send.lease; }
        if !send.active { send.active = true; self.ready.push_back(object); }
        self.again = true;
        true
    }

    pub fn release(&mut self, params: &api::FilesReleaseParams, route: u64, call: u64, out: &mut Out) -> bool {
        if let Some(lease) = params.lease {
            if let Some(object) = self.send.iter().find(|(_,s)| s.lease == lease && s.path == params.path).map(|(&o,_)|o) { self.stop(object,out); }
            out.result(route,call,Outcome::Ok(Vec::new()));
            return true;
        }
        let Some(leases) = self.leases.get_mut(&params.path) else { return false };
        let id = leases.pop().expect("a retained cache path has a lease");
        if leases.is_empty() {
            self.leases.remove(&params.path);
            self.copies.retain(|_,path|path.as_os_str().as_encoded_bytes() != params.path);
        }
        self.job(For::Release(Some((route,call))),Op::Release(id));
        true
    }

    fn remote_release(&mut self, route: u64, info: &api::FilesReadResult, out: &mut Out) {
        out.call(route, PART, commands::FilesRelease::ID, api::FilesReleaseParams { path: info.path.clone(), lease: info.lease }.encoded());
    }

    fn retire(&mut self, key: (u64,u32), info: &api::FilesReadResult) {
        if let Some(root) = &info.root && root.object == key.1 { self.retired.entry(key).and_modify(|v|*v=(*v).max(root.version)).or_insert(root.version); }
    }

    fn cancel(&mut self, key: (u64,u32), out: &mut Out) -> Option<Receive> {
        let read = self.receive.remove(&key)?;
        self.progress.remove(&key);
        self.probes.retain(|(route,_),object| (*route,*object) != key);
        if let Some(info) = &read.info { self.retire(key,info); self.remote_release(key.0,info,out); }
        else { self.stale.insert((key.0,read.own),key.1); }
        Some(read)
    }

    pub fn relay(&mut self, envelope: Envelope, _now: u64, out: &mut Out) -> Option<Envelope> {
        match &envelope {
            Envelope::Call(c) if c.route != 0 && c.part == PART && c.call < crate::relay::RESERVED => {
                if c.command == commands::FilesRead::ID && let Some(params) = api::FilesReadParams::decode(&c.params) {
                    let key = (c.route,params.object);
                    if let Some(old) = self.cancel(key,out) {
                        out.error(c.route,old.call,"file read replaced");
                        out.call(c.route,PART,commands::FilesCancel::ID,api::StateCancelParams { object: params.object }.encoded());
                    }
                    let own = out.call(c.route,PART,c.command,c.params.clone());
                    self.receive.insert(key,Receive { call:c.call, own, params, info:None, writer:None, replica:None, first:BTreeMap::new(), gone:None, queued:None });
                    return None;
                }
                if c.command == commands::FilesRelease::ID && let Some(p) = api::FilesReleaseParams::decode(&c.params) && self.release(&p,c.route,c.call,out) {
                    return None;
                }
            }
            Envelope::Cancel(c) if c.route != 0 => {
                if let Some(key) = self.receive.iter().find(|(key,r)| key.0 == c.route && r.call == c.call).map(|(&key,_)|key)
                    && let Some(read) = self.cancel(key,out) {
                    out.error(c.route,c.call,"cancelled");
                    return Some(Envelope::Cancel(api::EnvelopeCancel { route:c.route, call:read.own }));
                }
            }
            _ => {}
        }
        Some(envelope)
    }

    pub fn heard(&mut self, route: u64, envelope: &Envelope, _now: u64, out: &mut Out) -> bool {
        if let Envelope::Result(result) = envelope {
            if let Some(object) = self.probes.remove(&(route,result.call)) {
                if !matches!(result.outcome,Outcome::Ok(_)) { self.fail((route,object),"file source lost",false,out); }
                else if let Some(request) = self.receive.get_mut(&(route,object)).and_then(|r| r.queued.take()) {
                    self.probe((route,object),request,out);
                }
                return true;
            }
            if let Some(object) = self.stale.remove(&(route,result.call)) {
                if let Outcome::Ok(bytes) = &result.outcome && let Some(info) = commands::FilesRead::read_result(bytes) { self.retire((route,object),&info); self.remote_release(route,&info,out); }
                return true;
            }
            let Some(key) = self.receive.iter().find(|(key,r)| key.0 == route && r.own == result.call).map(|(&key,_)|key) else { return false };
            let info = match &result.outcome { Outcome::Ok(bytes) => commands::FilesRead::read_result(bytes), _ => None };
            let params = &self.receive[&key].params;
            // A size past `SIZE` is no file a host serves (the cache's byte count overflowed on one).
            let valid = info.as_ref().filter(|i| i.size <= SIZE).is_some_and(|i| {
                // An image has no revision: its window is at most the length asked for.
                let revision = if params.blob.is_some() { i.revision.is_none() && i.size <= params.length.unwrap_or(u64::MAX) }
                else { i.revision.as_ref().map_or(params.offset == 0 && params.length.is_none() && params.revision.is_none(), |r| {
                    params.revision.as_ref().is_none_or(|expected| expected == r)
                        && i.size == r.size.saturating_sub(params.offset).min(params.length.unwrap_or(u64::MAX))
                }) };
                revision && i.lease.is_some() && i.digest.as_ref().is_none_or(|d| d.len() == 32)
                    && i.root.as_ref().is_some_and(|r| r.object == key.1 && r.version > 0 && r.root.len() == 8 && r.count == i.size.div_ceil(filestates::state::CHUNK as u64))
            });
            if !valid {
                let read = self.receive.remove(&key).expect("the read owning its result");
                if let Some(info) = info { self.remote_release(route,&info,out); }
                let outcome = match &result.outcome { Outcome::Ok(_) => Outcome::Error("helper file result lacks a valid state".into()), other => other.clone() };
                out.result(route,read.call,outcome); return true;
            }
            let info = info.unwrap();
            let read = self.receive.get_mut(&key).unwrap();
            if read.info.as_ref() != Some(&info) { read.first.clear(); }
            read.info = Some(info.clone());
            let path = named(&read.params);
            let mut revision = info.root.as_ref().unwrap().root.clone(); revision.extend(info.size.to_le_bytes());
            let seed = self.copies.get(&(route,path.clone())).cloned();
            let own = read.own;
            let digest = info.digest.as_deref().map(|d| <filestates::state::Digest>::try_from(d).expect("a checked digest is 32 bytes"));
            let host = cache_host(route, digest.is_some());
            self.job(For::Open(key,own),Op::Open { spec:Spec { digest, host, path, revision, length:info.size }, seed });
            return true;
        }
        let Envelope::Notify(n) = envelope else { return false };
        let Some(api::Notify::Files(note)) = api::Notify::read(n.part,n.notify,&n.data) else { return false };
        let Ok(piece) = filestates::carried(note) else { return false };
        let key = (route,piece.object());
        if !self.receive.contains_key(&key) && let Some(floor) = self.retired.get(&key)
            && match &piece { Notify::Root(r) => r.version <= *floor, Notify::Gone(g) => g.version <= *floor, _ => false } { return true }
        let Some(read) = self.receive.get_mut(&key) else { return false };
        let Some(replica) = read.replica.as_mut() else { read.before_cache(piece); return true };
        if let Notify::Root(root) = &piece && Some(root) != read.info.as_ref().and_then(|i|i.root.as_ref()) { return true }
        if let Notify::Chunk(chunk) = &piece {
            let Some(info) = read.info.as_ref() else { return true };
            let count = info.size.div_ceil(CHUNK as u64);
            let expected = info.size.saturating_sub(chunk.index.saturating_mul(CHUNK as u64)).min(CHUNK as u64) as usize;
            if chunk.index >= count || chunk.data.len() != expected {
                self.fail(key, "invalid file chunk", true, out);
                return true;
            }
        }
        replica.apply(piece);
        self.check(key,out);
        true
    }

    fn fail(&mut self, key: (u64,u32), why: &str, discard: bool, out: &mut Out) {
        if let Some(mut read) = self.cancel(key,out) {
            drop(read.replica.take());
            if discard && let Some(writer) = read.writer.take() {
                self.job(For::Release(None),Op::Discard(writer));
            }
            out.error(key.0,read.call,why);
        }
    }

    fn probe(&mut self, key: (u64,u32), request: Command, out: &mut Out) {
        let inflight = self.probes.iter().filter(|((route,_),object)| (*route,**object) == key).count();
        if inflight >= crate::relay::RECOVERIES {
            if let Some(read) = self.receive.get_mut(&key) { read.queued = Some(request); }
            return;
        }
        let request = api::Command::Files(filestates::request(request));
        let (part,command) = request.id();
        let call = out.call(key.0,part,command,request.encoded());
        self.probes.insert((key.0,call),key.1);
    }

    fn check(&mut self, key: (u64,u32), out: &mut Out) {
        let (failed, reply, progress, finished) = {
            let read = self.receive.get_mut(&key).unwrap();
            let Some(replica) = &mut read.replica else { return };
            if let Some(writer) = &mut read.writer { writer.progress(replica.prefix()); }
            if replica.gone() {
                let discard = replica.prefix() == 0;
                self.fail(key, "file source ended", discard, out);
                return;
            }
            if let Some(why) = replica.failed() {
                (Some(why.to_owned()), None, None, None)
            } else {
                let reply = replica.reply(key.1);
                let progress = replica.progress();
                let root = replica.state().map(|state| state.root());
                let finished = root.map(|root| {
                    drop(read.replica.take());
                    let writer = read.writer.take().expect("a disk replica holds its cache writer");
                    (writer, root, read.own)
                });
                (None, reply, Some(progress), finished)
            }
        };
        if let Some(why) = failed { self.fail(key,&why,true,out); return }
        if let Some(request) = reply { self.probe(key,request,out); }
        if let Some((held,count)) = progress { self.progress.insert(key,(held as u64,count as u64)); }
        if let Some((writer,root,own)) = finished {
            self.job(For::Finish(key,own),Op::Finish { writer,root });
        }
    }

    fn ticket(&mut self, key: (u64,u32), own: u64, ticket: Ticket, out: &mut Out) {
        if !self.receive.get(&key).is_some_and(|r|r.own == own) { self.job(For::Release(None),Op::Release(ticket.id)); return }
        let read = self.receive.remove(&key).expect("ticket belongs to its waiting read");
        self.retire(key,read.info.as_ref().unwrap());
        self.progress.remove(&key);
        self.probes.retain(|(route,_),object|(*route,*object) != key);
        self.remote_release(key.0,read.info.as_ref().unwrap(),out);
        self.copies.insert((key.0,named(&read.params)),ticket.path.clone());
        let path = ticket.path.into_os_string().into_encoded_bytes();
        self.leases.entry(path.clone()).or_default().push(ticket.id);
        let mut bytes = Vec::new();
        commands::FilesRead::write_result(&api::FilesReadResult { path, revision:read.info.as_ref().and_then(|i|i.revision.clone()), ..Default::default() },&mut bytes);
        out.result(key.0,read.call,Outcome::Ok(bytes));
    }

    pub fn descriptor(&self)->Option<(crate::io::Descriptor,bool)>{self.worker.as_ref().and_then(Worker::descriptor)}
    fn pending(&self) -> Option<usize> {
        let held = self.receive.values().filter_map(|read| read.writer.as_ref().map(Writer::spec))
            .chain(self.queue.iter().filter_map(|(_, _, op)| match op { Op::Finish { writer, .. } | Op::Discard(writer) => Some(writer.spec()), _ => None }))
            .collect::<std::collections::BTreeSet<_>>();
        self.queue.iter().position(|(_, _, op)| !matches!(op, Op::Open { spec, .. } if held.contains(spec)))
    }

    pub fn deadline(&self, now: u64) -> Option<u64> {
        self.send.values().filter_map(|s| s.resend.deadline())
            .chain(self.completed.as_ref().map(|(at,_)| *at))
            .chain((self.again || (self.busy.is_none() && self.pending().is_some())).then_some(now)).min()
    }

    /// One admitted piece; the caller reserves link room before advancing a disk stream.
    fn next(&mut self, object: u32, now: u64) -> Option<Notify> {
        let send = self.send.get_mut(&object)?;
        send.active = false;
        for _ in 0..send.runs.len() { if send.runs.first().is_some_and(|(_,len)|send.at == *len) { send.runs.remove(0);send.at=0; } else { break } }
        let piece = if let Some(header) = send.header.take() { header }
            else if let Some(&(start,len)) = send.runs.first() {
                assert!(send.at < len,"stream cursor is inside its run");
                let chunk = send.disk.as_ref().expect("a live run holds its source").chunk(object,(start+send.at) as usize);
                send.at += 1;
                match chunk {
                    Ok(Some(chunk)) => chunk,
                    Ok(None)|Err(_) => {
                        // Keep only its terminal announcement until the parent releases this exact source lease.
                        send.disk.take();send.runs.clear();send.at=0;
                        send.announce(object)
                    }
                }
            } else { return None };
        send.resend.sent(&piece,now);
        self.timing.resend(&mut send.resend);
        send.active=true;self.ready.push_back(object);
        Some(piece)
    }

    pub fn step(&mut self, now: u64, out: &mut Out) -> io::Result<()> {
        if self.closing { self.close(now)?; return Ok(()) }
        self.io.clock(now);
        let mut completed = Vec::new();
        if self.completed.as_ref().is_some_and(|(at,_)| *at <= now) {
            completed.push(self.completed.take().expect("the recorded job is due").1);
        }
        self.worker.as_mut().unwrap().drain(|done|completed.push(done))?;
        for done in completed {
            if let Some(due) = self.io.job(done.id, true, now)? {
                if self.replay {return Err(io::Error::new(io::ErrorKind::InvalidData,"recorded worker completed before the source job was ready"))}
                assert!(self.completed.replace((due, done)).is_none(), "one disk job is active");
                continue;
            }
            let (id,who) = self.busy.take().expect("one active file worker job");
            assert_eq!(done.id,id,"file worker answers its active job");
            let (cache,result) = done.value.expect("file worker ownership is never cancelled");
            assert!(self.cache.replace(cache).is_none(),"file worker returns sole cache ownership");
            match (who,result) {
                #[cfg(feature = "local")]
                (For::Source { object,call,lease,path,revision }, result) if self.preparing.get(&object) == Some(&(call,lease)) => {
                    self.preparing.remove(&object);
                    match result {
                        Ok(Ready::Source(disk,size)) => {
                            let (count, digest) = (disk.len(), disk.digest());
                            let mut send = Send { lease,path:path.clone(),disk:Some(disk),resend:Resend::default(),runs:vec![(0,count as u64)],at:0,header:None,active:true };
                            let note = send.announce(object);
                            send.resend.sent(&note,now);
                            let Notify::Root(root) = note else { unreachable!() };
                            let mut bytes = Vec::new();
                            commands::FilesRead::write_result(&api::FilesReadResult { path:path.clone(), root:Some(root), size, lease:Some(lease), revision, digest:Some(digest.to_vec()) },&mut bytes);
                            out.result(0,call,Outcome::Ok(bytes));
                            self.send.insert(object,send);
                            self.ready.push_back(object);
                        }
                        Err(e) => out.error(0,call,e.to_string()),
                        _ => unreachable!("a source job returns a disk state"),
                    }
                }
                #[cfg(feature = "local")]
                (For::Source { .. },_) => {},
                (For::Open(key,own),Ok(Ready::Pending(writer,mut replica))) => {
                    if let Some(read) = self.receive.get_mut(&key).filter(|r|r.own == own) {
                        replica.apply(Notify::Root(read.info.as_ref().unwrap().root.clone().unwrap()));
                        for (index, data) in std::mem::take(&mut read.first) {
                            replica.apply(Notify::Chunk(api::StateChunk { object:key.1, index, data }));
                        }
                        if let Some(gone) = read.gone.take() { replica.apply(Notify::Gone(gone)); }
                        read.writer = Some(writer); read.replica = Some(replica);
                        self.check(key,out);
                    }
                }
                (For::Open(key,own)|For::Finish(key,own),Ok(Ready::Ticket(ticket))) => self.ticket(key,own,ticket,out),
                (For::Open(key,own)|For::Finish(key,own),Err(e)) => {
                    if self.receive.get(&key).is_some_and(|r|r.own == own) { self.fail(key,&e.to_string(),false,out); }
                }
                (For::Release(reply),result) => {
                    if let Some((route,call)) = reply { match result { Ok(Ready::Released) => out.result(route,call,Outcome::Ok(Vec::new())), Err(e) => out.error(route,call,e.to_string()), _ => unreachable!("release returns no file") } }
                }
                _ => unreachable!("file worker returns its operation's value"),
            }
        }
        if self.busy.is_none() && let Some(at) = self.pending() {
            let (id,who,op) = self.queue.remove(at).expect("eligible file work is queued");
            let mut cache = self.cache.take().expect("idle worker leaves cache with the part");
            let due=self.io.job(id,false,now)?;
            if let Some(due)=due.filter(|_|!self.replay) {
                let result = op.run(&mut cache,(&self.section,id));
                assert!(self.completed.replace((due, super::work::Completion { id, value: Some((cache, result)) })).is_none(), "one disk job is active");
            } else {
                let section=self.section.clone();
                self.worker.as_mut().unwrap().submit(id,move || { let result = op.run(&mut cache,(&section,id)); (cache,result) }).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"the idle file worker refused its job (a replay that went elsewhere)"))?;
            }
            self.busy = Some((id,who));
        }
        for (&object,send) in &mut self.send {
            self.timing.resend(&mut send.resend);
            if send.resend.poll(now) {
                if send.header.is_none() { send.header = Some(send.announce(object)); }
                if !send.active { send.active = true; self.ready.push_back(object); }
            }
        }
        self.again = false;
        let mut sent = Vec::new();
        for (&key @ (route,object),&(held,count)) in &self.progress {
            if out.budget(Class::Files) < self.room { break }
            out.notify(route,&api::Notify::Files(notify::Files::Progress(api::FilesProgress { object,held,count })));
            sent.push(key);
        }
        for key in sent { self.progress.remove(&key); }
        for _ in 0.. {
                if out.budget(Class::Files) < self.room { break }
                let Some(object) = self.ready.pop_front() else { break };
                let Some(piece) = self.next(object,now) else { continue };
                out.notify(0,&api::Notify::Files(filestates::carry(piece))); self.again = true;
        }
        Ok(())
    }

    pub fn close(&mut self,now:u64)->io::Result<bool> {
        self.io.clock(now);
        self.closing=true;self.again=false;self.ready.clear();
        self.receive.clear();self.send.clear();self.preparing.clear();self.queue.clear();
        let Some(worker)=self.worker.as_mut() else {return Ok(true)};
        worker.close()?;
        let mut completed=Vec::new();
        if self.completed.as_ref().is_some_and(|(at,_)|*at<=now) {completed.push(self.completed.take().unwrap().1);}
        if let Err(error)=worker.drain_with(|done,_|completed.push(done)) {self.close_error.get_or_insert(error);}
        for done in completed {
            match self.io.job(done.id,true,now) {
                Ok(Some(due))if !self.replay=>{self.completed=Some((due,done));continue},
                Ok(Some(_))=>{self.close_error.get_or_insert_with(||io::Error::new(io::ErrorKind::InvalidData,"recorded worker completed before the source job was ready"));},
                Err(error)=>{self.close_error.get_or_insert(error);},Ok(None)=>{},
            }
            self.busy.take();
            if let Some((cache,_))=done.value {self.cache=Some(cache);}
        }
        let finished=match worker.finish() {Ok(done)=>done,Err(error)=>{self.close_error.get_or_insert(error);true}};
        self.joined=finished;
        if !finished || self.completed.is_some() {return Ok(false)}
        self.close_error.take().map_or(Ok(true),Err)
    }
    /// Host `route` ended: the floors of its retired reads, its stale and probing calls, its progress and the copies
    /// its reads seeded from go (its numbers are never used again). Its reads in flight end through their lost answers.
    pub fn route_ended(&mut self, route: u64) {
        self.retired.retain(|(r, _), _| *r != route);
        self.stale.retain(|(r, _), _| *r != route);
        self.probes.retain(|(r, _), _| *r != route);
        self.progress.retain(|(r, _), _| *r != route);
        self.copies.retain(|(r, _), _| *r != route);
    }

    /// Tests: a route's read state as a read leaves it (a retired floor, a stale call, a probe, progress, a seed copy).
    #[cfg(test)]
    pub(super) fn remember(&mut self, route: u64, object: u32, call: u64) {
        self.retired.insert((route, object), 1);
        self.stale.insert((route, call), object);
        self.probes.insert((route, call + 100), object);
        self.progress.insert((route, object), (0, 1));
        self.copies.insert((route, b"/work/file".to_vec()), PathBuf::from("/cache/entry"));
    }

    /// Tests: the routes any of that state is kept for.
    #[cfg(test)]
    pub(super) fn routes(&self) -> Vec<u64> {
        let mut routes: Vec<u64> = self.retired.keys().map(|k| k.0).chain(self.stale.keys().map(|k| k.0)).chain(self.probes.keys().map(|k| k.0))
            .chain(self.progress.keys().map(|k| k.0)).chain(self.copies.keys().map(|k| k.0)).collect();
        routes.sort(); routes.dedup(); routes
    }

    pub fn end(&mut self) { self.receive.clear(); self.send.clear(); self.preparing.clear(); self.queue.clear(); self.completed.take(); self.cache.take(); self.worker.take(); }
}

/// What a host's copy is scoped by, never this helper's route number alone, which another helper (another session)
/// gives another host. A copy whose source said its content's full digest is named by its content: checked against
/// that digest when it is filled and whenever it is used again (cache.rs `whole`), it is the same bytes whichever host
/// it came from, so it is shared, never another file's. One without a digest (an older helper) is this session's alone.
/// (Not the host's own identity: what a host says it is, its machine and boot ids, is private to its recordings, which
/// the replay scrub rewrites, and a name hashed from it could not be.)
pub(super) fn cache_host(route: u64, digest: bool) -> String {
    if digest { "content".into() } else { format!("session {} route {route}", session()) }
}

/// This helper's own session, for copies only it may use (a source that says no digest): its process and when it
/// started, which no other helper shares.
fn session() -> &'static str {
    static SESSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SESSION.get_or_init(|| {
        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        format!("{}.{started}", std::process::id())
    })
}
