//! 0.1.9 core/tail.rs and harnesses/{claude,codex}/overview.rs: an independent list summary, not a chat page.
//! The existing transcript Manager owns jobs, watches and cleanup; this bounded read only keeps what a row shows.
use super::transcript::Key;
use crate::parts::files::source::{Io,Metadata};
use json::Json;
use std::{io,path::Path,sync::atomic::AtomicBool};

const TAIL:u64=256*1024;
const CAP:u64=4*1024*1024;
const TITLED:u64=1024*1024;
const ANCHOR:usize=64;

#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub(super) struct Row {pub preview:Option<String>,pub time_ms:Option<i64>,pub reply_ms:Option<i64>,pub started_ms:Option<i64>,pub title:Option<String>}
#[derive(Debug,Default,PartialEq,Eq)]
struct Line {time_ms:Option<i64>,answer:Option<(String,Option<i64>)>,ended:Option<i64>,started:Option<i64>,title:Option<String>}
#[derive(Clone,Default)]
/// `settled`: a timed line older than the answer was seen, so the answer's time is its first write's (`scan`).
struct Found {time_ms:Option<i64>,answer:Option<(String,Option<i64>)>,settled:bool,ended:Option<i64>,started:Option<i64>,title:Option<String>}
impl Found {
    fn scan(&mut self,bytes:&[u8],classify:&mut dyn FnMut(&[u8])->Line) {
        for bytes in bytes.split(|byte|*byte==b'\n').rev() {
            if bytes.iter().all(u8::is_ascii_whitespace){continue}
            let line=classify(bytes);
            self.time_ms=self.time_ms.or(line.time_ms);
            if self.ended.is_none()&&self.answer.is_none(){self.ended=line.ended;}
            let answer=line.answer.and_then(|(text,time)|cut(&text).map(|text|(text,time)));
            if self.answer.is_none(){self.answer=answer;}
            else if !self.settled {
                // One message written twice in a row (Codex: item_completed, then its response_item a few milliseconds
                // later) answered when first written, as the page keeps its first time: else a thread read through its
                // page stays unread against this row's later time (upstream 82d7d1c, tail.rs).
                match (&mut self.answer,answer) {
                    (Some((text,time)),Some((older,at))) if *text==older=>{if at.is_some(){*time=at;}}
                    (_,older) if older.is_some()||line.time_ms.is_some()=>self.settled=true,
                    _=>{}
                }
            }
            self.started=self.started.or(line.started);
            self.title=self.title.take().or(line.title);
        }
    }
    /// `newer` (lines after these) over these. The newer lines' answer, written twice across the two reads: its time is the
    /// first write's when that write is the newest timed line of these (`scan`).
    fn under(self,newer:Self)->Self {
        let (answer,settled)=match (newer.answer,self.answer) {
            (Some((text,time)),Some((older,at))) if !newer.settled&&text==older&&at.is_some()&&at==self.time_ms=>(Some((text,at.or(time))),true),
            (Some(answer),_)=>(Some(answer),newer.settled||self.time_ms.is_some()),
            (None,older)=>(older,self.settled),
        };
        Self {time_ms:newer.time_ms.or(self.time_ms),answer,settled,ended:newer.ended.or(self.ended),started:newer.started.or(self.started),title:newer.title.or(self.title)}
    }
    fn row(&self)->Row {Row {preview:self.answer.as_ref().map(|(text,_)|text.clone()),time_ms:self.time_ms,reply_ms:self.answer.as_ref().and_then(|(_,time)|*time).max(self.ended),started_ms:self.started,title:self.title.clone()}}
}
fn cut(text:&str)->Option<String> {let text=text.trim();(!text.is_empty()).then(||super::preview(text))}
fn text<'a>(value:&'a Json,key:&str)->Option<&'a str>{value.get(key)?.text()}
fn contains(bytes:&[u8],needle:&[u8])->bool{bytes.windows(needle.len()).any(|part|part==needle)}
fn classify(key:&Key,attachments:&Path)->Box<dyn FnMut(&[u8])->Line> {
    if key.harness=="claude" {
        let session=key.session.clone();let mut parser=super::claude::Parser::new(&session,attachments);let mut timed=false;
        return Box::new(move|bytes|{
            let mut out=Line::default();
            if !(contains(bytes,b"\"uuid\"")||contains(bytes,b"-title\""))||timed&&contains(bytes,b"\"tool_result\""){return out}
            let Ok(root)=super::json::read(bytes)else{return out};
            if root.get("isSidechain")==Some(&Json::Bool(true))||text(&root,"sessionId")!=Some(session.as_str())||text(&root,"type").is_none(){return out}
            if let Some(title)=super::claude::Parser::title(&root){out.title=title;return out}
            if super::claude::Parser::notification(&root).is_some(){return out}
            let Some(id)=text(&root,"uuid")else{return out};let items=parser.parse(&root,id);
            out.time_ms=items.iter().rev().find_map(|item|item.record.time_ms);timed|=out.time_ms.is_some();
            out.answer=items.iter().rev().find(|item|super::answers(&item.record)).map(|item|(super::said(&item.record),item.record.time_ms));
            let time=|kind|items.iter().filter(|item|item.record.kind==kind).find_map(|item|item.record.time_ms);
            out.ended=time(messages::api::ChatKind::TURN_ENDED);out.started=time(messages::api::ChatKind::TURN_STARTED);out
        });
    }
    Box::new(|bytes|{
        use super::codex::{records::content,tools};
        let mut out=Line::default();let Ok(root)=super::json::read(bytes)else{return out};
        let Some(payload)=root.get("payload").filter(|payload|matches!(payload,Json::Object(_)))else{return out};
        let stamp=text(&root,"timestamp").and_then(super::date::parse);
        let seconds=|key|payload.get(key).and_then(Json::number).and_then(super::date::seconds).or(stamp);
        let mut time=Some(stamp);
        match text(&root,"type") {
            Some("event_msg")=>match text(payload,"type").unwrap_or("") {
                "task_started"=>{time=Some(seconds("started_at"));out.started=seconds("started_at");}
                "task_complete"|"turn_aborted"=>{
                    time=Some(seconds("completed_at"));out.ended=seconds("completed_at");
                    out.answer=payload.get("error").and_then(|error|text(error,"message")).filter(|error|!error.trim().is_empty())
                        .map(|error|(format!("{}{}",super::ERROR_MARK,error.trim()),out.ended));
                }
                "user_message"=>{},
                "agent_message"=>out.answer=Some((text(payload,"message").unwrap_or("").into(),stamp)),
                "agent_reasoning" if text(payload,"text").is_some_and(|text|!text.is_empty())=>{},
                "item_completed"=>{
                    let Some(item)=payload.get("item")else{return out};
                    match text(item,"type") {
                        Some("EnteredReviewMode")=>out.started=stamp,
                        Some("ExitedReviewMode")=>out.ended=stamp,
                        Some("UserMessage")=>{},
                        Some("AgentMessage")=>out.answer=Some((content(item.get("content")),stamp)),
                        Some("Reasoning")=>{if item.get("summary_text").and_then(Json::list).is_none_or(|parts|parts.iter().all(|part|part.text().is_none_or(str::is_empty))){time=None;}},
                        _ if tools::item(item,false).is_none()=>time=None,
                        _=>{},
                    }
                }
                "patch_apply_begin"|"patch_apply_end" if text(payload,"call_id").is_some()&&payload.get("changes").and_then(|changes|tools::patch("overview",changes,"completed")).is_some()=>{},
                _=>time=None,
            },
            Some("response_item")=>match text(payload,"type").unwrap_or("") {
                "message" if text(payload,"role")==Some("assistant")&&text(payload,"channel")!=Some("analysis")=>out.answer=Some((content(payload.get("content")),stamp)),
                "reasoning" if !content(payload.get("summary")).is_empty()=>{},
                "function_call"|"custom_tool_call"|"function_call_output"|"custom_tool_call_output"=>{},
                _=>time=None,
            },
            Some("compacted")=>{},_=>time=None,
        }
        out.time_ms=time.flatten();out
    })
}

#[derive(Clone)]
pub(super) struct Saved {metadata:Metadata,complete:u64,anchor:Vec<u8>,found:Found,pub used:u64}
fn anchor(bytes:&[u8])->Vec<u8>{bytes[bytes.len().saturating_sub(ANCHOR)..].to_vec()}
fn changed()->io::Error{io::Error::new(io::ErrorKind::InvalidData,"The transcript was replaced while it was read")}
fn checked(source:&dyn Io,owner:(&str,u64),path:&Path,metadata:&Metadata,offset:u64,length:u64,stop:&AtomicBool)->io::Result<Vec<u8>> {
    let file=source.open(owner,path)?;let before=file.metadata()?;
    if !before.regular||before.device!=metadata.device||before.inode!=metadata.inode||before.size<metadata.size{return Err(changed())}
    super::paging::read(file.as_ref(),offset,length as usize,stop)
}
/// One stat on an unchanged file; otherwise its appended complete lines, or the backwards doubling tail search in 019.
pub(super) fn read(source:&dyn Io,owner:(&str,u64),path:&Path,key:&Key,attachments:&Path,previous:Option<Saved>,stop:&AtomicBool)->io::Result<(Row,Option<Saved>)> {
    tail(source,owner,path,key.harness=="claude",&||classify(key,attachments),previous,stop)
}
/// `read` with the harness's projection of lines (`classify`, one per read) and whether its lines can name it (`titled`).
fn tail(source:&dyn Io,owner:(&str,u64),path:&Path,titled:bool,classify:&dyn Fn()->Box<dyn FnMut(&[u8])->Line>,previous:Option<Saved>,stop:&AtomicBool)->io::Result<(Row,Option<Saved>)> {
    for attempt in 0..=2 {
        let metadata=match source.open(owner,path).and_then(|file|file.metadata()) {Ok(metadata)=>metadata,Err(error)if error.kind()==io::ErrorKind::NotFound=>return Ok((Row::default(),None)),Err(error)=>return Err(error)};
        if !metadata.regular{return Err(io::Error::new(io::ErrorKind::InvalidData,"The transcript is not a file"))}
        let same=previous.clone().filter(|entry|entry.metadata.device==metadata.device&&entry.metadata.inode==metadata.inode);
        let result:io::Result<Saved>=(||{
            if let Some(entry)=same {
                if entry.metadata.size==metadata.size&&entry.metadata.modified==metadata.modified {return Ok(entry)}
                if metadata.size>entry.metadata.size&&metadata.size-entry.complete<=CAP {
                    let offset=entry.complete.saturating_sub(entry.anchor.len() as u64);
                    let bytes=checked(source,owner,path,&metadata,offset,metadata.size-offset,stop)?;
                    if bytes.starts_with(&entry.anchor) {
                        let kept=entry.anchor.len();
                        let Some(end)=bytes[kept..].iter().rposition(|byte|*byte==b'\n')else{return Ok(Saved{metadata,..entry})};
                        let mut newer=Found::default();newer.scan(&bytes[kept..kept+end],classify().as_mut());
                        return Ok(Saved{metadata,complete:entry.complete+end as u64+1,anchor:anchor(&bytes[..kept+end+1]),found:entry.found.under(newer),used:0})
                    }
                }
            }
            let mut classify=classify();let mut found=Found::default();let mut start=metadata.size;let mut head=Vec::new();let mut complete=None;let mut ending=Vec::new();
            loop {
                let read_so_far=metadata.size-start;
                if start==0||read_so_far>=CAP||found.answer.is_some()&&(!titled||found.title.is_some()||read_so_far>=TITLED){break}
                let length=read_so_far.max(TAIL).min(CAP-read_so_far.min(CAP)).min(start);let offset=start-length;
                let mut region=checked(source,owner,path,&metadata,offset,length,stop)?;region.append(&mut head);
                if complete.is_none() {
                    match region.iter().rposition(|byte|*byte==b'\n') {
                        Some(end)=>{complete=Some(offset+end as u64+1);region.truncate(end+1);ending=anchor(&region);}
                        None=>{head=region;start=offset;continue}
                    }
                }
                let lines=if offset>0 {let first=region.iter().position(|byte|*byte==b'\n').map_or(region.len(),|at|at+1);let lines=region.split_off(first);head=region;lines}else{region};
                start=offset;found.scan(&lines,classify.as_mut());
            }
            let size=metadata.size;
            Ok(Saved{metadata,complete:complete.unwrap_or(if start==0{0}else{size}),anchor:ending,found,used:0})
        })();
        match result {
            Ok(saved)=>return Ok((saved.found.row(),Some(saved))),
            Err(error)if attempt<2&&matches!(error.kind(),io::ErrorKind::UnexpectedEof|io::ErrorKind::NotFound|io::ErrorKind::InvalidData)=>continue,
            Err(error)=>return Err(error),
        }
    }
    unreachable!()
}

#[cfg(test)]
#[path="overview.test.rs"]
mod tests;
#[cfg(test)]
#[path="overview.tail.test.rs"]
mod tail_tests;
#[cfg(test)]
#[path="overview.codex.test.rs"]
mod codex_tests;
