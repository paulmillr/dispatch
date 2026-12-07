//! 0.1.9 helper/core/src/tail.test.rs (ba4c94696), the list read through `tail` here: a stat is an open whose file is
//! not read (each read opens the file it reads); a call during a read is the transcript Manager's (its queue).
use super::*;
use crate::parts::files::source::File;
use std::sync::{Arc,Condvar,Mutex,atomic::{AtomicUsize,Ordering}};

/// A transcript in memory: its bytes, identity and the reads (offset, length) taken from it.
#[derive(Clone,Debug)]
struct Snapshot {bytes:Vec<u8>,metadata:Metadata,reads:Arc<Mutex<Vec<(u64,usize)>>>}
impl state::Source for Snapshot {
    fn length(&self)->io::Result<u64>{Ok(self.bytes.len() as u64)}
    fn read_at(&self,data:&mut[u8],offset:u64)->io::Result<usize>{
        self.reads.lock().unwrap().push((offset,data.len()));
        let offset=(offset as usize).min(self.bytes.len());let length=data.len().min(self.bytes.len()-offset);
        data[..length].copy_from_slice(&self.bytes[offset..offset+length]);Ok(length)
    }
}
impl File for Snapshot {fn metadata(&self)->io::Result<Metadata>{Ok(self.metadata.clone())}}

/// The transcript's source; `during` appends to it as it is opened the nth time, `held` stops that open till released.
#[derive(Default)]
struct World {file:Mutex<Option<Snapshot>>,opens:AtomicUsize,during:Mutex<Option<(usize,String)>>,held:Arc<(Mutex<Option<usize>>,Condvar)>,saved:Mutex<Option<Saved>>}
impl Io for World {
    fn sequence(&self)->u64{1}
    fn private(&self,_:&Path)->io::Result<()>{Ok(())}
    fn open(&self,_:(&str,u64),_:&Path)->io::Result<Box<dyn File>>{
        let opened=self.opens.fetch_add(1,Ordering::SeqCst)+1;
        {let (lock,changed)=&*self.held;let mut held=lock.lock().unwrap();if *held==Some(opened){changed.notify_all();while held.is_some(){held=changed.wait(held).unwrap();}}}
        let during=self.during.lock().unwrap().take_if(|(at,_)|*at==opened);
        if let Some((_,text))=during{self.append(&text);}
        Ok(Box::new(self.file.lock().unwrap().clone().ok_or(io::ErrorKind::NotFound)?))
    }
}
impl World {
    fn new(text:&str)->Self {
        let world=Self::default();
        *world.file.lock().unwrap()=Some(Snapshot{bytes:text.as_bytes().to_vec(),metadata:Metadata{regular:true,size:text.len() as u64,device:1,inode:1,modified:1,changed:1},reads:Default::default()});
        world
    }
    fn get(&self)->Row {
        let (row,saved)=tail(self,("tail-test",1),Path::new("/transcript"),true,&lines,self.saved.lock().unwrap().take(),&AtomicBool::new(false)).unwrap();
        *self.saved.lock().unwrap()=saved;row
    }
    /// The file at the path is now `text` under `inode`: renamed over (another inode) or written again in place.
    fn write(&self,text:&str,inode:u64){
        let mut file=self.file.lock().unwrap();let file=file.as_mut().unwrap();
        file.bytes=text.as_bytes().to_vec();file.metadata.size=file.bytes.len() as u64;file.metadata.inode=inode;file.metadata.modified+=1;file.metadata.changed+=1;
    }
    fn append(&self,text:&str){
        let mut file=self.file.lock().unwrap();let file=file.as_mut().unwrap();
        file.bytes.extend_from_slice(text.as_bytes());file.metadata.size=file.bytes.len() as u64;file.metadata.modified+=1;file.metadata.changed+=1;
    }
    /// (stats, reads) since the last call: opens that read nothing, and the reads (offset, length).
    fn counts(&self)->(usize,Vec<(u64,u64)>) {
        let reads=std::mem::take(&mut *self.file.lock().unwrap().as_ref().unwrap().reads.lock().unwrap());
        let opens=self.opens.swap(0,Ordering::SeqCst);
        (opens-reads.len(),reads.into_iter().map(|(offset,length)|(offset,length as u64)).collect())
    }
}

/// Test lines: `a <ms> <text>` an answer, `e <ms>` a turn end, `s <ms>` a turn start, `r <ms>` another record,
/// `t <title>` a title; anything else yields nothing.
fn lines()->Box<dyn FnMut(&[u8])->Line> {
    Box::new(|line:&[u8]| {
        let line=String::from_utf8_lossy(line).into_owned();
        let mut words=line.splitn(3,' ');
        let (kind,first,rest)=(words.next().unwrap_or(""),words.next().unwrap_or(""),words.next().unwrap_or(""));
        let time=first.parse::<i64>().ok();
        let mut out=Line::default();
        match kind {
            "a"=>(out.time_ms,out.answer)=(time,Some((rest.into(),time))),
            "e"=>(out.time_ms,out.ended)=(time,time),
            "s"=>(out.time_ms,out.started)=(time,time),
            "r"=>out.time_ms=time,
            "t"=>out.title=Some(format!("{first} {rest}").trim().into()),
            _=>{}
        }
        out
    })
}
/// `count` other records of `size` bytes each, times from `from`.
fn filler(count:usize,size:usize,from:i64)->String{(0..count).map(|n|format!("r {} {}\n",from+n as i64,"x".repeat(size))).collect()}

#[test]
fn a_large_transcript_is_read_only_at_its_end(){
    // 8 MiB of records, then the title, an answer and some tool records.
    let text=filler(8*1024,1024,1)+"t Fix the login form\n"+"a 50000 The form posts again.\n"+&filler(20,100,50001);
    let world=World::new(&text);
    let overview=world.get();
    assert_eq!(overview.preview.as_deref(),Some("The form posts again."));
    assert_eq!(overview.title.as_deref(),Some("Fix the login form"));
    assert_eq!(overview.time_ms,Some(50020));
    assert_eq!(overview.reply_ms,Some(50000));
    let (stats,reads)=world.counts();
    assert_eq!(stats,1);
    let size=text.len() as u64;
    assert_eq!(reads,[(size-TAIL,TAIL)],"one read of the last {TAIL} bytes");
}

#[test]
fn no_answer_near_the_end_reads_back_to_the_cap(){
    // An answer 6 MiB from the end lies past the cap: no preview, and no more than CAP read.
    let text="a 1 Too far back.\n".to_owned()+&filler(6*1024,1024,2);
    let world=World::new(&text);
    let overview=world.get();
    assert_eq!(overview.preview,None);
    let (_,reads)=world.counts();
    let read:u64=reads.iter().map(|(_,length)|length).sum();
    assert_eq!(read,CAP);
    assert_eq!(reads.iter().map(|(_,length)|*length/1024).collect::<Vec<_>>(),[256,256,512,1024,2048]);

    // Within it: found by reading back, each read as long as all before it.
    let text="t Title\n".to_owned()+"a 1 Found it.\n"+&filler(600,1024,2);
    let world=World::new(&text);
    let overview=world.get();
    assert_eq!((overview.preview.as_deref(),overview.title.as_deref()),(Some("Found it."),Some("Title")));
    let (_,reads)=world.counts();
    assert_eq!(reads.len(),3);
    assert_eq!(reads.last().map(|(offset,_)|*offset),Some(0));
}

#[test]
fn a_line_split_across_two_reads_is_read_whole(){
    // The answer line straddles the first read's start.
    let answer=format!("a 7 {}\n","y".repeat(1000));
    let tail=filler(1,(TAIL as usize)-500,8);
    let text=filler(10,100,1)+&answer+&tail;
    let world=World::new(&text);
    let overview=world.get();
    // 0.1.9 Overview::PREVIEW (helper/core/src/api.rs:895): 280 characters, then the ellipsis.
    assert_eq!(overview.preview.map(|text|text.chars().count()),Some(280+1));
    assert_eq!(overview.reply_ms,Some(7));
}

#[test]
fn an_unchanged_transcript_costs_a_stat(){
    let world=World::new(&("a 1 Hello.\n".to_owned()+&filler(10,100,2)));
    let first=world.get();
    let _=world.counts();
    let second=world.get();
    assert_eq!(first,second);
    assert_eq!(world.counts(),(1,Vec::new()));
}

#[test]
fn an_append_is_read_from_the_last_complete_line(){
    let text="a 1 Hello.\n".to_owned()+&filler(10,100,2);
    let world=World::new(&text);
    let _=world.get();
    let _=world.counts();
    // An unfinished line: not taken yet, and the row stays as it was.
    world.append("a 20 The new ans");
    let overview=world.get();
    assert_eq!(overview.preview.as_deref(),Some("Hello."));
    // From where the last complete line ended, with the 64 bytes before it (an append, not a file written again).
    let end=text.len() as u64;
    let (_,reads)=world.counts();
    assert_eq!(reads,[(end-64,64+16)]);
    world.append("wer.\ne 21\n");
    let overview=world.get();
    assert_eq!(overview.preview.as_deref(),Some("The new answer."));
    assert_eq!((overview.time_ms,overview.reply_ms),(Some(21),Some(21)));
    let (_,reads)=world.counts();
    assert_eq!(reads,[(end-64,64+26)]);
    // The next one starts after these lines.
    world.append("r 22\n");
    let _=world.get();
    let (_,reads)=world.counts();
    assert_eq!(reads,[(end+26-64,64+5)]);
}

#[test]
fn a_replaced_or_shortened_transcript_is_read_again(){
    let world=World::new(&("a 1 Old.\n".to_owned()+&filler(10,100,2)));
    let _=world.get();
    // Another file renamed over it: another inode.
    world.write("a 5 New.\n",2);
    assert_eq!(world.get().preview.as_deref(),Some("New."));
    // Written again in place, shorter.
    world.write("a 6 Short.\n",2);
    assert_eq!(world.get().preview.as_deref(),Some("Short."));
    *world.file.lock().unwrap()=None;
    assert_eq!(world.get(),Row::default());
}

#[test]
fn appends_during_a_read_wait_for_the_next(){
    let text="a 1 Hello.\n".to_owned()+&filler(10,100,2);
    let world=World::new(&text);
    // Claude writes between the stat and the read: no error, the row is the file the stat found.
    *world.during.lock().unwrap()=Some((2,"a 30 Later.\n".into()));
    let overview=world.get();
    assert_eq!(overview.preview.as_deref(),Some("Hello."));
    assert_eq!(world.get().preview.as_deref(),Some("Later."));

    // A call while a read runs gets one more read after it, which sees what was written meanwhile: the list's reads
    // of a transcript (its Manager), a codex rollout here.
    let rollout=|text:&str,second:u8|format!("{{\"timestamp\":\"2026-10-20T12:00:{second:02}.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"agent_message\",\"message\":\"{text}\"}}}}\n");
    let world=Arc::new(World::new(&rollout("Later.",30)));
    let mut manager=super::super::transcript::Manager::new_listing(world.clone(),"/attachments".into(),Default::default(),"tail-test".into());
    let key=messages::api::ChatKeyTranscript{key:"codex".into(),path:b"/transcript".to_vec(),session:"s".into(),earlier:None,child:messages::api::ChatChild::Listing};
    // The first read waits in its read's open (after its stat), while the file grows and the list asks again.
    *world.held.0.lock().unwrap()=Some(2);
    manager.open(&key).unwrap();
    manager.step(0).unwrap();
    {let (lock,changed)=&*world.held;let held=lock.lock().unwrap();let _held=changed.wait_while(held,|_|world.opens.load(Ordering::SeqCst)<2).unwrap();}
    world.append(&rollout("Newest.",40));
    manager.open(&key).unwrap();
    {let (lock,changed)=&*world.held;*lock.lock().unwrap()=None;changed.notify_all();}
    let row=|manager:&super::super::transcript::Manager|manager.row(&Key::from(&key)).and_then(|row|row.preview.clone());
    let until=std::time::Instant::now()+std::time::Duration::from_secs(10);
    while row(&manager).as_deref()!=Some("Newest.")&&std::time::Instant::now()<until {manager.step(0).unwrap();std::thread::sleep(std::time::Duration::from_millis(5));}
    assert_eq!(row(&manager).as_deref(),Some("Newest."));
    assert!(world.opens.load(Ordering::SeqCst)>=3,"the second call read the file again");
    manager.close();
}

#[test]
fn the_reply_is_the_answer_or_a_later_turn_end(){
    // A turn end after the answer (an interrupt) moves the reply; records after it do not.
    let world=World::new("a 10 Done.\ne 12\nr 15\nr 16\n");
    let overview=world.get();
    assert_eq!((overview.time_ms,overview.reply_ms),(Some(16),Some(12)));
    // An older turn end does not.
    let world=World::new("e 5\na 10 Done.\nr 15\n");
    assert_eq!(world.get().reply_ms,Some(10));
}
