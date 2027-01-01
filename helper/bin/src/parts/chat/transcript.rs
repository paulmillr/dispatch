//! One native transcript page shape for each harness, using the shared observed file source.
use super::paging::{Line,Reverse};
use crate::parts::files::source::Io;
use std::{io,path::Path,sync::atomic::{AtomicBool,Ordering}};
mod cursor;
mod pi;
mod codex;
use cursor::Cursor;

pub(crate) use crate::chat::Parsed;

pub(super) struct Page {
    pub lines:Vec<Line>,
    pub head:Line,
    pub before:u64,
    cursor:Cursor,
    reader:Reverse,
    older:std::collections::VecDeque<Line>,
    /// A page grown from one already read (`grow`): what lies before it was looked through for the title then.
    searched:bool,
    /// While set, the lines `older` gives are kept (newest first) for the next read of a grown file (`Kept::older`).
    keeping:bool,
    kept:Vec<Line>,
}

impl Page {
    pub fn rewind(&mut self,at:u64)->io::Result<()> {
        // The lines a grown page kept from before `at` stay (`grow`): the file is read again only past them.
        if self.older.front().is_some_and(|line|line.end==at){return Ok(())}
        self.reader.restart(at)?;self.older.clear();Ok(())
    }
    /// How far back `older` goes for what a page lacks (0.1.9 tail.rs CAP): from the file's end, an earlier page from its start.
    pub fn floor(&self,key:&Key)->u64 {
        if key.earlier.is_none(){self.cursor.metadata.size}else{self.before}.saturating_sub(CAP)
    }
    pub fn older(&mut self,stop:&AtomicBool)->io::Result<Option<Line>> {
        loop {
            if let Some(line)=self.older.pop_front(){if self.keeping{self.kept.push(line.clone());}return Ok(Some(line))}
            if self.reader.position()==0{return Ok(None)}
            self.older.extend(self.reader.next(stop)?);
        }
    }
}

/// A read: what it parsed, where its page begins, its file's identity, the page's lines (`Kept`); None: the file was the
/// one already read (only its attributes changed).
enum Resolved {Page {parsed:Parsed,before:u64,cursor:Cursor,kept:Kept},Listing(super::overview::Row),Same(Kept)}

/// The lines of the newest page read, kept for its next read: a file that only grew is read from where its last complete
/// line ended (0.1.9 helper/core/src/tail.rs, claude archive.rs growth checks), not as a whole page again.
/// `older`: the lines before the page its context was found in, newest first.
#[derive(Clone)]
struct Kept {lines:Vec<Line>,head:Line,older:Vec<Line>}

/// How far back from the file's end (an earlier page: from its start) a page's context and title are looked for (0.1.9
/// helper/core/src/tail.rs CAP).
const CAP:u64=4_194_304;

/// One archive shared by its listing, blocks, outputs and diffs. A child never
/// rereads the file independently from the snapshot named by its listing.
#[derive(Clone,PartialEq,Eq,PartialOrd,Ord)]
pub(super) struct Key {
    pub harness:String,
    pub path:Vec<u8>,
    pub session:String,
    pub earlier:Option<String>,
    pub leaf:Option<Option<String>>,
}

impl From<&messages::api::ChatKeyTranscript> for Key {
    fn from(key:&messages::api::ChatKeyTranscript)->Self {
        Self{harness:key.key.clone(),path:key.path.clone(),session:key.session.clone(),earlier:key.earlier.clone(),leaf:None}
    }
}

struct View {
    sender:chat::Chat,
    pending:bool,
    error:Option<String>,
    earlier:Option<String>,
    generation:Option<String>,
    invalidated:bool,
    cursor:Option<Cursor>,
    watch:Option<u64>,
    kept:Option<Kept>,
    overview:Option<super::overview::Row>,
}

type Done=io::Result<Option<Resolved>>;
type Ancestry=std::collections::BTreeMap<Key,(String,super::claude::Parser)>;

pub(super) struct Manager {
    source:std::sync::Arc<dyn Io>,
    listing:bool,
    tails:std::sync::Arc<std::sync::Mutex<(u64,std::collections::BTreeMap<Key,super::overview::Saved>)>>,
    ancestry:std::sync::Arc<std::sync::Mutex<Ancestry>>,
    /// What is kept of the databases Grok 2.0's conversations are in, by their path.
    stores:std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<Vec<u8>,super::grok::unified::Memo>>>,
    views:std::collections::BTreeMap<Key,View>,
    queue:std::collections::VecDeque<(Key,bool)>,
    worker:Option<crate::parts::work::Worker<Done>>,
    busy:Option<(u64,Key)>,
    delayed:Option<(u64,crate::parts::work::Completion<Done>)>,
    closing:bool,
    joined:bool,
    attachments:std::path::PathBuf,
    tape:crate::tape::Tape,
    section:String,
    observer:Option<crate::watch::Shared>,
    failure:Option<io::Error>,
}

impl Manager {
    pub fn new(source:std::sync::Arc<dyn Io>,attachments:std::path::PathBuf,tape:crate::tape::Tape,section:String)->Self {
        Self{source,listing:false,tails:Default::default(),ancestry:Default::default(),stores:Default::default(),views:Default::default(),queue:Default::default(),worker:None,
            busy:None,delayed:None,closing:false,joined:false,attachments,tape,section,observer:None,failure:None}
    }

    /// Independent summaries for chat.list (019 tail.rs); never feed a chat's page, cache generation, cards or state.
    pub fn new_listing(source:std::sync::Arc<dyn Io>,attachments:std::path::PathBuf,tape:crate::tape::Tape,section:String)->Self {
        let mut manager=Self::new(source,attachments,tape,section);manager.listing=true;manager
    }
    pub fn row(&self,key:&Key)->Option<&super::overview::Row>{self.views.get(key)?.overview.as_ref()}
    pub fn ready(&self,key:&Key)->bool{self.views.get(key).is_some_and(|view|view.error.is_some()||if self.listing{view.overview.is_some()}else{view.generation.is_some()})}

    pub fn open(&mut self,key:&messages::api::ChatKeyTranscript)->io::Result<()> {self.select(key,None)}

    pub fn select(&mut self,key:&messages::api::ChatKeyTranscript,leaf:Option<Option<String>>)->io::Result<()> {
        if self.closing {return Err(io::ErrorKind::BrokenPipe.into())}
        use std::os::unix::ffi::OsStrExt;
        let path=Path::new(std::ffi::OsStr::from_bytes(&key.path));
        if !path.is_absolute()||key.path.contains(&0) {return Err(io::ErrorKind::InvalidInput.into())}
        let refresh=matches!(key.child,messages::api::ChatChild::Listing);
        let mut key=Key::from(key);key.leaf=leaf;
        // A listing opened again is answered by its own read of the file as it is now, as upstream reads afresh on every
        // open (2dc162c9 helper/harnesses/claude/src/harness.rs:160-167): the earlier snapshot is no answer. The file's
        // identity (cursor, watch) stays, so a file that only grew keeps its generation. Opening one of its children
        // must keep the parent's exact roots instead of rereading.
        let (cursor,watch)=match self.views.get_mut(&key) {
            Some(_) if !refresh=>return Ok(()),
            Some(view)=>(view.cursor.take(),view.watch),
            None if key.earlier.is_none()=>{
                if self.observer.is_none(){self.observer=Some(crate::watch::Observer::new(self.tape.clone(),self.section.clone())?);}
                // A database's changes go to the log beside it first.
                let log=super::grok::unified::owns(path).then(||path.with_extension("sqlite-wal"));
                {let watch=self.observer.as_ref().unwrap().borrow_mut().watch(log.as_deref().unwrap_or(path),false);(None,if self.listing{watch.ok()}else{Some(watch?)})}
            }
            None=>(None,None),
        };
        let mut sender=chat::Chat::default();
        sender.set::<chat::Item>(&[],&[],&Default::default());
        self.views.insert(key.clone(),View{sender,pending:true,error:None,earlier:None,
            generation:None,invalidated:false,cursor,watch,kept:None,overview:None});
        if let Some((_,requested))=self.queue.iter_mut().find(|(queued,_)|queued==&key) {*requested=true;}
        else {self.queue.push_back((key,true));}
        Ok(())
    }

    /// Why the newest read of `key` failed; None once a read succeeds.
    pub fn error(&self,key:&Key)->Option<String> {self.views.get(key)?.error.clone()}

    pub fn value(&self,key:&messages::api::ChatKeyTranscript,child:&chat::Child)->Option<Vec<u8>> {
        let view=self.views.get(&Key::from(key))?;
        // The default sender is not a read result. A completed empty snapshot
        // has a generation and can truthfully report missing metadata.
        if view.generation.is_none()&&view.error.is_none(){return None}
        let state=view.sender.state(child)?;
        match chat::value(child,state)? {
            chat::Value::Listing(mut value)=>{
                value.value.transcript=view.error.is_none().then(||key.path.clone());
                value.pending=view.pending;value.error=view.error.clone();value.earlier=view.earlier.clone();
                value.generation=view.generation.clone();value.invalidated=view.invalidated;
                Some(value.encoded())
            }
            chat::Value::Records(value)=>Some(value.encoded()),
            chat::Value::Text(value)=>Some(value.into_bytes()),
        }
    }

    pub fn deadline(&self,now:u64)->Option<u64> {
        self.delayed.as_ref().map(|(at,_)|*at)
            .or_else(||(!self.closing&&self.busy.is_none()&&!self.queue.is_empty()).then_some(now))
    }
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)> {
        let mut descriptors=self.worker.as_ref().and_then(|worker|worker.descriptor()).into_iter().collect::<Vec<_>>();
        if let Some(observer)=&self.observer {descriptors.extend(observer.borrow().descriptor());}
        descriptors
    }

    pub fn retain(&mut self,keys:&std::collections::BTreeSet<Key>) {
        self.queue.retain(|(key,_)|keys.contains(key));
        self.views.retain(|key,view|{
            if keys.contains(key){return true}
            if let (Some(observer),Some(token))=(&self.observer,view.watch){observer.borrow_mut().unwatch(token);}
            false
        });
    }

    pub fn resume(&mut self)->io::Result<bool> {
        if !self.closing{return Ok(true)}
        if !self.finish()?{return Ok(false)}
        let listing=self.listing;
        *self=Self::new(self.source.clone(),self.attachments.clone(),self.tape.clone(),self.section.clone());
        self.listing=listing;
        Ok(true)
    }

    pub fn step(&mut self,now:u64)->io::Result<Vec<(Key,String,bool,Parsed)>> {
        let mut pages=Vec::new();
        if let Some(observer)=&self.observer {
            let changed=observer.borrow_mut().changed()?;
            for (key,view) in &mut self.views {
                if view.watch.is_some_and(|id|changed.contains(&id))&&!self.queue.iter().any(|(queued,_)|queued==key) {
                    self.queue.push_back((key.clone(),false));
                }
            }
        }
        let mut completed=Vec::new();
        if self.delayed.as_ref().is_some_and(|(at,_)|*at<=now) {
            completed.push(self.delayed.take().unwrap().1);
        }
        if let Some(worker)=&mut self.worker && let Err(error)=worker.drain_with(|done,_|completed.push(done)) {
            // A failed worker cannot finish its admitted read. Cancel only this error path, then reap it.
            if let Err(failure)=worker.close(){self.failure.get_or_insert(failure);}self.busy=None;self.delayed=None;return Err(error)
        }
        for done in completed {
            if let Some(due)=self.source.job(done.id,true,now)? {
                self.delayed=Some((due,done));continue
            }
            let (id,key)=self.busy.take().ok_or(io::ErrorKind::InvalidData)?;
            if id!=done.id {return Err(io::ErrorKind::InvalidData.into())}
            let result=done.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into()));
            // A later explicit read owns the next snapshot. Observer dirtiness alone must not starve completed reads.
            if self.queue.iter().any(|(queued,requested)|queued==&key&&*requested) {continue}
            if let Some(view)=self.views.get_mut(&key) {
                let pending=std::mem::replace(&mut view.pending,false);
                match result {
                    // The file already read: only its attributes changed (0.1.9 tail.rs: an unchanged transcript costs a stat).
                    Ok(None)=>view.pending=pending,
                    // Its lines stay kept: a later growth is still read from where they end, not as a whole page.
                    Ok(Some(Resolved::Same(kept)))=>{view.kept=Some(kept);view.pending=pending;}
                    Ok(Some(Resolved::Listing(row)))=>{view.overview=Some(row);view.error=None;view.pending=false;}
                    Ok(Some(Resolved::Page{parsed,before:lower,cursor,kept}))=>{
                        view.kept=Some(kept);
                        let generation=cursor.generation();
                        let initial=pending||view.generation.as_ref()!=Some(&generation);
                        view.pending=key.earlier.is_none()&&parsed.value.conversation.is_none();
                        let earlier=(lower>0).then_some(lower);
                        view.earlier=earlier.map(|at|cursor.text(at));
                        view.generation=Some(generation.clone());
                        view.cursor=Some(cursor);
                        view.sender=Default::default();
                        let items:Vec<_>=parsed.items.iter().map(|(_,item)|item.clone()).collect();
                        let mut merge=crate::chat::Chat::default();
                        merge.receive(&items,true,false);
                        view.sender.set(&[],&merge.records(),&parsed.value);
                        view.error=None;
                        view.invalidated=false;
                        pages.push((key.clone(),generation,initial,parsed));
                    }
                    Err(error)=>{
                        view.invalidated=key.earlier.is_some()&&error.kind()==io::ErrorKind::InvalidData;
                        view.error=Some(error.to_string());
                    }
                }
            }
        }
        if self.closing||self.busy.is_some(){return Ok(pages)}
        if let Some((key,requested))=self.queue.pop_front() {
            let id=self.source.sequence();
            // A newest page its watch saw change continues from the lines read before (`grow`); an open reads afresh.
            let kept=self.views.get_mut(&key).filter(|_|!requested&&key.earlier.is_none()).and_then(|view|view.kept.take());
            let source=self.source.clone();
            let request=key.clone();
            let owner=format!("{}/worker",self.section);
            let expected=self.views.get(&key).and_then(|view|view.cursor.clone());
            let attachments=self.attachments.clone();
            let ancestry=self.ancestry.clone();let stores=self.stores.clone();
            let (listing,tails)=(self.listing,self.tails.clone());
            let keys=self.views.keys().cloned().map(|mut key|{key.earlier=None;key}).collect::<std::collections::BTreeSet<_>>();
            let run=move |stop:std::sync::Arc<AtomicBool>| {
                use std::os::unix::ffi::OsStrExt;
                let path=Path::new(std::ffi::OsStr::from_bytes(&request.path));
                if listing {
                    let previous=tails.lock().map_err(|_|io::Error::other("Transcript tail cache failed"))?.1.get(&request).cloned();
                    let (row,saved)=super::overview::read(source.as_ref(),(&owner,id),path,&request,&attachments,previous,&stop)?;
                    let mut tails=tails.lock().map_err(|_|io::Error::other("Transcript tail cache failed"))?;
                    tails.0+=1;let used=tails.0;
                    match saved {Some(mut saved)=>{saved.used=used;tails.1.insert(request,saved);},None=>{tails.1.remove(&request);}}
                    if tails.1.len()>256&&let Some(old)=tails.1.iter().min_by_key(|(_,saved)|saved.used).map(|(key,_)|key.clone()){tails.1.remove(&old);}
                    return Ok(Some(Resolved::Listing(row)))
                }
                // Grok 2.0 keeps a conversation in a database: its log is made from that, once for this read.
                let mut facts=None;
                let made=if request.harness=="grok"&&super::grok::unified::owns(path) {
                    let mut stores=stores.lock().map_err(|_|io::Error::other("Transcript store worker failed"))?;
                    stores.retain(|path,_|keys.iter().any(|key|key.path==*path));
                    let (file,said)=super::grok::unified::open(source.as_ref(),(&owner,id),path,stores.entry(request.path.clone()).or_default(),&stop)?;
                    facts=Some(said);Some(file)
                }else{None};
                let open=||->io::Result<Box<dyn crate::parts::files::source::File>>{match &made{Some(file)=>Ok(Box::new(file.clone())),None=>source.open((&owner,id),path)}};
                let grown=match (kept,&expected) {
                    (Some(kept),Some(cursor))=>grow(&open,&request,cursor,kept,&stop)?,
                    _=>None,
                };
                let mut page=match grown {
                    Some(Grown::Same(kept))=>return Ok(Some(Resolved::Same(kept))),
                    Some(Grown::Page(page))=>page,
                    None=>page(&open,&request,expected,&stop)?,
                };
                let mut ancestry=ancestry.lock().map_err(|_|io::Error::other("Transcript ancestry worker failed"))?;
                ancestry.retain(|key,_|keys.contains(key));
                let mut parsed=project(&request,&mut page,&stop,&attachments,&mut ancestry)?;
                if let Some(facts)=facts{parsed.goal=Some(0);parsed.value.goal=facts.goal;parsed.value.usage=facts.usage;}
                Ok(Some(Resolved::Page{parsed,before:page.before,cursor:page.cursor,kept:Kept{lines:page.lines,head:page.head,older:page.kept}}))
            };
            // A worker that cannot start now (descriptors or threads exhausted) reads on a later pass: the page waits,
            // never this helper's end (a replay's error is its recording's).
            if self.worker.is_none(){match crate::parts::work::Worker::new(1,1,self.tape.clone(),format!("{}/worker",self.section)){
                Ok(worker)=>self.worker=Some(worker),
                Err(error) if !self.tape.replaying()=>{crate::hooks::noted(&WORKER,&format!("dispatch-helper: the transcript reader did not start: {error}"));return Ok(pages)}
                Err(error)=>return Err(error),
            }}
            self.source.job(id,false,now)?;
            self.worker.as_mut().unwrap().submit_cancellable(id,run)?;
            self.busy=Some((id,key));
        }
        Ok(pages)
    }

    pub fn close(&mut self) {
        self.closing=true;self.queue.clear();
        if let Some(observer)=self.observer.take()&&let Err(error)=observer.borrow_mut().close(){self.failure.get_or_insert(error);}
        // An admitted bounded read finishes before close. In particular, a
        // recording and its replay must perform the same accepted source reads.
        if self.busy.is_none()&&let Some(worker)=&mut self.worker {if let Err(error)=worker.close(){self.failure.get_or_insert(error);}}
    }
    pub fn finish(&mut self)->io::Result<bool> {
        if self.joined{return self.failure.take().map_or(Ok(true),Err)}
        if !self.closing||self.busy.is_some()||self.delayed.is_some(){return Ok(false)}
        self.joined=match &mut self.worker {Some(worker)=>{worker.close()?;match worker.finish(){Ok(done)=>done,Err(error)=>{self.joined=true;return Err(error)}}},None=>true};
        if self.joined&&let Some(error)=self.failure.take(){return Err(error)}
        Ok(self.joined)
    }
}

/// Opens the file a page is read from.
type Open<'a>=&'a dyn Fn()->io::Result<Box<dyn crate::parts::files::source::File>>;

/// The retained native readers use these byte bounds before projection. Record
/// selection is separate: one native JSON line can contain several content items.
pub(super) fn page(open:Open,key:&Key,expected:Option<Cursor>,stop:&AtomicBool)->io::Result<Page> {
    let file=open()?;
    let metadata=file.metadata()?;
    let mut expected=key.earlier.as_ref().map(|text|Cursor::read(key,text)).transpose()?.or(expected);
    if let Some(cursor)=&expected&&let Err(error)=cursor.check(file.as_ref(),&metadata,stop) {
        if key.earlier.is_some(){return Err(error)}
        expected=None;
    }
    let before=key.earlier.as_ref().map(|_|expected.as_ref().unwrap().position);
    let mut cursor=Cursor::new(key,file.as_ref(),metadata,stop)?;
    if let Some(previous)=expected {
        cursor.origin=previous.origin;cursor.selection=previous.selection;cursor.leaf=previous.leaf;
    }
    let mut reader=Reverse::new(file,0,Some(before.unwrap_or(cursor.metadata.size)),4_194_304)?;
    let head=reader.head(stop)?;
    let budget=if before.is_some(){2_097_152}else{4_194_304};
    let limit=if before.is_some(){200}else{400};
    // Lines its parser never reads (Claude's request logs: `claude::readable`) fill no page; 16 pages of them end it.
    let readable:fn(&[u8])->Option<bool>=if key.harness=="claude"{super::claude::readable}else{|_|Some(true)};
    let mut lines=Vec::new();
    let end=reader.position();
    let mut position=end;
    let mut skipped=0;
    let mut counted=0;
    let full=|position:u64,skipped:u64,counted:usize|end-position-skipped>=budget||counted>=limit||skipped>=budget*16;
    loop {
        if stop.load(Ordering::Acquire){return Err(io::ErrorKind::Interrupted.into())}
        if position==0||full(position,skipped,counted) {break}
        let chunk=reader.next(stop)?;
        if chunk.is_empty() {
            if reader.position()==position {return Err(io::Error::other("Transcript read made no progress"))}
            // A long line may cross blocks without yielding a record yet.
            if lines.is_empty(){position=reader.position();}
        }
        for line in chunk {
            position=line.start;
            match readable(&line.bytes){
                Some(visible)=>{if visible{counted+=1}else{skipped+=line.end-line.start}lines.push(line)},
                None=>skipped+=line.end-line.start,
            }
            if full(position,skipped,counted) {break}
        }
    }
    lines.reverse();
    reader.restart(position)?;
    Ok(Page{lines,head,before:position,cursor,reader,older:Default::default(),searched:false,keeping:false,kept:Vec::new()})
}

enum Grown {Same(Kept),Page(Page)}

/// The newest page of a file that only grew since `kept` was read from it: the lines after its last complete one, read
/// from there, joined to `kept` and cut to a page as `page` cuts one (Claude's). Same: the file read before (only its
/// attributes changed; any harness), `kept` given back. None: read it whole (`page`): another file, a rewrite, an append past CAP, or a Pi
/// page that grew.
fn grow(open:Open,key:&Key,expected:&Cursor,kept:Kept,stop:&AtomicBool)->io::Result<Option<Grown>> {
    let file=open()?;
    let metadata=file.metadata()?;
    if expected.check(file.as_ref(),&metadata,stop).is_err(){return Ok(None)}
    if metadata.size==expected.metadata.size{return Ok(Some(Grown::Same(kept)))}
    // A Pi page is its session tree's branch, read back to its root as it reads (pi::read): read whole. A Codex page reads
    // back only for turns its lines lack (codex::read), from where its kept lines begin.
    if !matches!(key.harness.as_str(),"claude"|"codex"|"nanocodex"|"agy"|"grok"){return Ok(None)}
    let mut lines=kept.lines;
    if lines.last().is_some_and(|line|!line.complete){lines.pop();}
    let Some(from)=lines.last().map(|line|line.end) else {return Ok(None)};
    if metadata.size-from>CAP{return Ok(None)}
    let bytes=super::paging::read(file.as_ref(),from,(metadata.size-from) as usize,stop)?;
    let (mut start,mut rest)=(from,bytes.as_slice());
    while let Some(at)=rest.iter().position(|byte|*byte==b'\n') {
        let (line,next)=rest.split_at(at+1);
        lines.push(super::paging::Line{start,end:start+line.len() as u64,bytes:line.to_vec(),complete:true});
        (start,rest)=(start+line.len() as u64,next);
    }
    if !rest.is_empty(){lines.push(super::paging::Line{start,end:metadata.size,bytes:rest.to_vec(),complete:false});}
    // As `page` selects: newest first until its budget, line limit or skip cap is reached.
    let readable:fn(&[u8])->Option<bool>=if key.harness=="claude"{super::claude::readable}else{|_|Some(true)};
    let (end,mut skipped,mut counted,mut keep)=(metadata.size,0,0,0);
    for line in lines.iter().rev() {
        keep+=1;
        match readable(&line.bytes){Some(true)=>counted+=1,_=>skipped+=line.end-line.start}
        if end-line.start-skipped>=4_194_304||counted>=400||skipped>=4_194_304*16 {break}
    }
    let page=lines.split_off(lines.len()-keep);
    let before=page.first().map_or(end,|line|line.start);
    // What lies before it, as `older` would read it: the lines the page let go and those read before them, then the file.
    let older:std::collections::VecDeque<Line>=lines.into_iter().rev().chain(kept.older).collect();
    let mut cursor=Cursor::new(key,file.as_ref(),metadata,stop)?;
    cursor.origin=expected.origin;cursor.selection=expected.selection.clone();cursor.leaf=expected.leaf.clone();
    let reader=Reverse::new(file,0,Some(older.back().map_or(before,|line|line.start)),4_194_304)?;
    Ok(Some(Grown::Page(Page{lines:page,head:kept.head,before,cursor,reader,older,searched:true,keeping:false,kept:Vec::new()})))
}

fn project(key:&Key,page:&mut Page,stop:&AtomicBool,attachments:&Path,ancestry:&mut Ancestry)->io::Result<Parsed> {
    match key.harness.as_str() {
        "claude"=>{
            // Context and title are looked for back to CAP only (0.1.9 tail.rs): from the end, an earlier page from its start.
            let floor=page.floor(key);
            let mut parser=super::claude::Parser::new(&key.session,attachments);
            let mut owner=key.clone();owner.earlier=None;
            let generation=page.cursor.generation();
            if let Some((previous,known))=ancestry.get(&owner)&&previous==&generation {
                parser.inherit(known);
                if key.earlier.is_none(){parser.inherit_live(known);}
            }
            let mut context=page.lines.iter().find_map(|line|parser.context(&line.bytes))
                .filter(|(_,start)|!*start).map(|(turn,_)|turn);
            let starts=page.lines.first().and_then(|line|parser.context(&line.bytes)).is_some_and(|(_,start)|start);
            if context.is_none()&&!starts {
                page.keeping=true;
                loop {
                    let Some(line)=page.older(stop)?.filter(|line|line.start>=floor) else {break};
                    parser.earlier(&line.bytes);
                    if let Some((turn,_))=parser.context(&line.bytes) {context=Some(turn);break}
                }
                page.keeping=false;
            }
            let mut parsed=parser.page(page.lines.iter().map(|line|(line.start,line.bytes.as_slice())),context.as_deref())?;
            if key.earlier.is_none()&&!page.searched&&(parser.value.title.is_none()||parser.configured.is_none()) {
                loop {
                    let Some(line)=page.older(stop)?.filter(|line|line.start>=floor) else {break};
                    if parser.earlier(&line.bytes){break}
                }
            }
            let known=ancestry.entry(owner).or_insert_with(||(generation.clone(),super::claude::Parser::new(&key.session,attachments)));
            if known.0!=generation {*known=(generation,super::claude::Parser::new(&key.session,attachments));}
            known.1.inherit(&parser);
            if key.earlier.is_none(){known.1.inherit_live(&parser);}
            parsed.value=parser.value;
            parsed.value.key=key.harness.clone();
            Ok(parsed)
        }
        "codex"|"nanocodex"=>codex::read(key,page,stop),
        "agy"=>{
            use super::agy::transcript::{Context,Place};
            // A page that starts inside a turn looks back for it, to CAP as Claude's: a page moving on with its file
            // keeps its records in the turns they were in.
            let mut place=Place::default();
            if let Some(mut context)=Context::new(page.lines.iter().map(|line|line.bytes.as_slice())) {
                let floor=page.floor(key);page.keeping=true;
                loop {
                    let Some(line)=page.older(stop)?.filter(|line|line.start>=floor) else {place=context.place();break};
                    if let Some(found)=context.earlier(&line.bytes) {place=found;break}
                }
                page.keeping=false;
            }
            let mut parsed=super::agy::transcript::read(page.lines.iter().map(|line|(line.start,line.bytes.as_slice())),place,stop)?;
            parsed.value.key=key.harness.clone();
            parsed.value.harness="Antigravity".into();
            parsed.value.conversation=Some(key.session.clone());
            Ok(parsed)
        },
        "grok"=>{
            use super::grok::transcript::{self,opens,turn};
            // A page that starts inside a turn looks back for the message that opened it, to CAP as Claude's.
            let mut place=None;
            if page.lines.first().is_some_and(|line|!opens(&line.bytes)) {
                let floor=page.floor(key);page.keeping=true;
                while let Some(line)=page.older(stop)?.filter(|line|line.start>=floor) {
                    if opens(&line.bytes){place=Some(turn(line.start));break}
                }
                page.keeping=false;
            }
            let mut parsed=transcript::read(page.lines.iter().map(|line|(line.start,line.bytes.as_slice())),place,stop)?;
            parsed.value.key=key.harness.clone();
            parsed.value.harness="Grok".into();
            parsed.value.conversation=Some(key.session.clone());
            Ok(parsed)
        },
        "pi"=>pi::read(key,page,stop,attachments),
        _=>Err(io::Error::new(io::ErrorKind::Unsupported,"This native transcript parser is not available")),
    }
}

#[cfg(test)]
#[path = "transcript.test.rs"]
mod tests;

/// The transcript reader's worker did not start (said once a helper: hooks::noted).
static WORKER:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
