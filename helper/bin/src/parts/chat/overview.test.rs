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

/// Seeded random transcripts for each harness's reader (Claude, Codex, Pi lines with fields at their edges,
/// deep nesting, lines cut mid-token, a huge line, invalid UTF-8), read on a worker's 2 MiB stack: no panic, no stack
/// overflow, and every time the row states within what a receiving helper takes (chat.rs `TIME`). A failure names the
/// seed and the case.
#[test]
fn random_transcripts_never_panic_and_state_times_in_range(){
    struct Rng(u64);
    impl Rng {
        fn next(&mut self)->u64{self.0^=self.0>>12;self.0^=self.0<<25;self.0^=self.0>>27;self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)}
        fn below(&mut self,n:u64)->u64{if n==0{0}else{self.next()%n}}
        fn pick<'a>(&mut self,items:&[&'a str])->&'a str{items[self.below(items.len() as u64) as usize]}
    }
    fn line(rng:&mut Rng)->Vec<u8>{
        let n=|rng:&mut Rng|rng.pick(&["0","1","-1","1792411200","9999999999999","9223372036854775807","-9223372036854775808","1e300","\"x\"","null"]).to_string();
        let stamp=|rng:&mut Rng|rng.pick(&["2026-10-20T12:00:00.000Z","9999-12-31T23:59:59.999Z","0000-01-01T00:00:00Z","2026-13-40T99:99:99Z","x",""]).to_string();
        let text=match rng.below(12){
            0=>format!(r#"{{"timestamp":"{}","type":"event_msg","payload":{{"type":"{}","turn_id":"t1","started_at":{},"completed_at":{},"message":"m"}}}}"#,stamp(rng),rng.pick(&["task_started","task_complete","turn_aborted","agent_message","token_count"]),n(rng),n(rng)),
            1=>format!(r#"{{"timestamp":"{}","type":"response_item","payload":{{"type":"{}","role":"assistant","content":[{{"type":"output_text","text":"{}"}}],"name":"shell","arguments":"{{}}"}}}}"#,stamp(rng),rng.pick(&["message","function_call","function_call_output","reasoning"]),rng.pick(&["Done.","","\\u0000"])),
            2=>format!(r#"{{"uuid":"u{}","sessionId":"{SESSION}","type":"{}","timestamp":"{}","message":{{"role":"assistant","content":[{{"type":"{}","text":"t","name":"Edit","input":{{"old_string":"a","new_string":"b\nc"}},"id":"x"}}]}}}}"#,rng.below(9),rng.pick(&["assistant","user","system","summary"]),stamp(rng),rng.pick(&["text","tool_use","tool_result","thinking"])),
            3=>format!(r#"{{"type":"message","id":"m{}","timestamp":"{}","message":{{"role":"{}","timestamp":{},"content":[{{"type":"text","text":"x"}}]}}}}"#,rng.below(9),stamp(rng),rng.pick(&["assistant","user","toolResult"]),n(rng)),
            4=>format!(r#"{{"type":"session","id":"{SESSION}","timestamp":"{}","cwd":"/work"}}"#,stamp(rng)),
            5=>"[".repeat(rng.below(5000) as usize),
            6=>format!("{{\"a\":{}}}","[{\"b\":".repeat(rng.below(2000) as usize)),
            7=>"x".repeat(rng.below(5000) as usize),
            8=>return (0..rng.below(200)).map(|_|rng.next() as u8).collect(),
            9=>format!(r#"{{"type":"custom-title","customTitle":"{}","sessionId":"{SESSION}"}}"#,rng.pick(&["t","","\u{1b}[31m"])),
            _=>format!(r#"{{"timestamp":"{}","type":"turn_context","payload":{{"model":"m","effort":"high"}}}}"#,stamp(rng)),
        };
        let mut bytes=text.into_bytes();
        if rng.below(6)==0{let cut=rng.below(bytes.len() as u64+1) as usize;bytes.truncate(cut);}
        bytes
    }
    std::thread::Builder::new().stack_size(2<<20).spawn(||{
        for case in 0..60u64 {
            let seed=0x7a11_0000+case;let mut rng=Rng(seed);
            let mut bytes=Vec::new();
            for _ in 0..1+rng.below(40){bytes.extend(line(&mut rng));bytes.push(b'\n');}
            if rng.below(10)==0{bytes.extend(vec![b'y';3<<20]);bytes.push(b'\n');}
            let source=Source{file:Mutex::new(Snapshot{metadata:Metadata{regular:true,size:bytes.len() as u64,device:1,inode:1,modified:1,changed:1},bytes,reads:Default::default()}),opens:AtomicUsize::new(0)};
            for harness in ["claude","codex","pi"] {
                let key=Key{harness:harness.into(),path:b"/transcript".to_vec(),session:SESSION.into(),earlier:None,leaf:None};
                let read=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||read(&source,("fuzz",1),Path::new("/transcript"),&key,Path::new("/attachments"),None,&AtomicBool::new(false))));
                let Ok(read)=read else{panic!("transcript fuzz: seed {seed:#x}, case {case}, {harness} panicked")};
                if let Ok((row,_))=read {
                    for time in [row.time_ms,row.reply_ms,row.started_ms].into_iter().flatten() {
                        assert!(time.abs()<=super::super::TIME,"transcript fuzz: seed {seed:#x}, case {case}, {harness}: a time of {time}");
                    }
                }
            }
        }
    }).unwrap().join().unwrap();
}
/// A turn that failed answers with its error, marked and long enough for the app to read a provider's JSON.
#[test]
fn a_failed_turns_preview_is_its_error(){
    let failed=|error:&str|answer("Done",1)+&format!("{{\"timestamp\":\"2026-10-20T12:00:03.000Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_complete\",\"turn_id\":\"t\",\"error\":{{\"message\":\"{error}\"}}}}}}\n");
    let(row,_)=Source::new(&failed("Selected model is at capacity.")).row("codex",None);
    assert_eq!(row.preview.as_deref(),Some("⚠ Selected model is at capacity."));
    let long="x".repeat(1000);let(row,_)=Source::new(&failed(&long)).row("codex",None);
    assert_eq!(row.preview,Some(format!("⚠ {long}")));
    let(row,_)=Source::new(&answer(&long,1)).row("codex",None);assert_eq!(row.preview.unwrap().chars().count(),281,"a reply is cut");
}
