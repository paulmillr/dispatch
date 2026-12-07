use super::*;
use crate::parts::files::source::{File,Native};
use std::sync::{Arc,Mutex,atomic::{AtomicUsize,Ordering}};
const SESSION:&str="019a0000-0000-7000-8000-000000000001";
#[derive(Clone,Debug)]
struct Snapshot {bytes:Vec<u8>,metadata:Metadata,reads:Arc<Mutex<Vec<(u64,usize)>>>}
impl state::Source for Snapshot {
    fn length(&self)->io::Result<u64>{Ok(self.bytes.len() as u64)}
    fn read_at(&self,data:&mut[u8],offset:u64)->io::Result<usize>{self.reads.lock().unwrap().push((offset,data.len()));let offset=(offset as usize).min(self.bytes.len());let length=data.len().min(self.bytes.len()-offset);data[..length].copy_from_slice(&self.bytes[offset..offset+length]);Ok(length)}
}
impl File for Snapshot {fn metadata(&self)->io::Result<Metadata>{Ok(self.metadata.clone())}}
struct Source {file:Mutex<Snapshot>,opens:AtomicUsize}
impl Io for Source {
    fn sequence(&self)->u64{1}
    fn private(&self,_:&Path)->io::Result<()>{Ok(())}
    fn open(&self,_:(&str,u64),_:&Path)->io::Result<Box<dyn File>>{self.opens.fetch_add(1,Ordering::Relaxed);Ok(Box::new(self.file.lock().unwrap().clone()))}
}
impl Source {
    fn new(text:&str)->Self{Self{file:Mutex::new(Snapshot{bytes:text.as_bytes().to_vec(),metadata:Metadata{regular:true,size:text.len() as u64,device:1,inode:1,modified:1,changed:1},reads:Default::default()}),opens:AtomicUsize::new(0)}}
    fn append(&self,text:&str){let mut file=self.file.lock().unwrap();file.bytes.extend_from_slice(text.as_bytes());file.metadata.size=file.bytes.len() as u64;file.metadata.modified+=1;file.metadata.changed+=1;}
    fn reads(&self)->Vec<(u64,usize)>{std::mem::take(&mut*self.file.lock().unwrap().reads.lock().unwrap())}
    fn row(&self,key:&str,saved:Option<Saved>)->(Row,Option<Saved>){read(self,("tail-test",1),Path::new("/transcript"),&Key{harness:key.into(),path:b"/transcript".to_vec(),session:SESSION.into(),earlier:None,leaf:None},Path::new("/attachments"),saved,&AtomicBool::new(false)).unwrap()}
}
fn answer(text:&str,second:u8)->String{format!("{{\"timestamp\":\"2026-10-20T12:00:{second:02}.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"agent_message\",\"message\":\"{text}\"}}}}\n")}
#[test]
fn an_unchanged_summary_costs_only_a_stat_and_an_append_reads_only_new_complete_lines(){
    let source=Source::new(&answer("First",1));let (first,saved)=source.row("codex",None);assert_eq!(first.preview.as_deref(),Some("First"));source.reads();
    let before=source.opens.load(Ordering::Relaxed);let (same,saved)=source.row("codex",saved);assert_eq!(same,first);assert!(source.reads().is_empty());assert_eq!(source.opens.load(Ordering::Relaxed)-before,1);
    let append=answer("Next",2);source.append(append.trim_end_matches('\n'));let (unfinished,saved)=source.row("codex",saved);assert_eq!(unfinished,first);source.reads();
    source.append("\n");let (next,_)=source.row("codex",saved);assert_eq!(next.preview.as_deref(),Some("Next"));
    assert!(source.reads().iter().all(|(_,length)|*length<=ANCHOR+append.len()));
}
#[test]
fn a_summary_ignores_token_counts_and_analysis_but_a_later_turn_end_is_the_reply(){
    let lines=answer("Done",1)+"{\"timestamp\":\"2026-10-20T12:00:03.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"turn_aborted\",\"turn_id\":\"t\"}}\n"+
        "{\"timestamp\":\"2026-10-20T12:00:04.000Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"assistant\",\"channel\":\"analysis\",\"content\":\"Thinking\"}}\n"+
        "{\"timestamp\":\"2026-10-20T12:00:05.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\"}}\n";
    let(row,_)=Source::new(&lines).row("codex",None);assert_eq!(row.preview.as_deref(),Some("Done"));assert_eq!(row.time_ms,super::super::date::parse("2026-10-20T12:00:03.000Z"));assert_eq!(row.reply_ms,row.time_ms);
}
#[test]
fn a_replaced_or_rewritten_transcript_is_read_fresh(){
    let source=Source::new(&answer("First",1));let(_,saved)=source.row("codex",None);
    {let mut file=source.file.lock().unwrap();file.bytes=answer("Other",2).into_bytes();file.metadata.inode+=1;file.metadata.size=file.bytes.len() as u64;}
    let(row,_)=source.row("codex",saved);assert_eq!(row.preview.as_deref(),Some("Other"));
}
#[test]
fn an_answer_search_reads_no_more_than_four_mib(){
    let source=Source::new(&(answer("Too old",1)+&"not json\n".repeat(CAP as usize/8)));let(row,_)=source.row("codex",None);assert_eq!(row.preview,None);assert!(source.reads().iter().map(|(_,length)|*length).sum::<usize>()<=CAP as usize);
}
#[test]
fn a_missing_transcript_is_an_empty_row(){
    let native=Native::default();let key=Key{harness:"codex".into(),path:Vec::new(),session:SESSION.into(),earlier:None,leaf:None};
    assert_eq!(read(&native,("missing",1),Path::new("/nonexistent-dispatch-transcript"),&key,Path::new("/attachments"),None,&AtomicBool::new(false)).unwrap().0,Row::default());
}
/// One message written twice in a row (Codex: item_completed, then its response_item milliseconds later) answers when
/// first written, as the thread's page keeps its first time: within one read, and across two (the second write appended
/// after a read); an earlier message of the same words past a timed line is another (upstream 82d7d1c tail.test.rs
/// a_message_written_twice_answers_when_first_written).
#[test]
fn a_message_written_twice_answers_when_first_written(){
    let at=|second:u8|super::super::date::parse(&format!("2026-10-20T12:00:{second:02}.000Z"));
    let (row,_)=Source::new(&(answer("Implemented it.",35)+&answer("Implemented it.",38))).row("codex",None);
    assert_eq!((row.preview.as_deref(),row.reply_ms),(Some("Implemented it."),at(35)));
    let source=Source::new(&answer("Done.",35));let (first,saved)=source.row("codex",None);assert_eq!(first.reply_ms,at(35));
    source.append(&answer("Done.",38));let (again,_)=source.row("codex",saved);assert_eq!(again.reply_ms,at(35));
    let user="{\"timestamp\":\"2026-10-20T12:00:20.000Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Again\"}}\n";
    let (said,_)=Source::new(&(answer("Done.",10)+user+&answer("Done.",30))).row("codex",None);assert_eq!(said.reply_ms,at(30));
}
