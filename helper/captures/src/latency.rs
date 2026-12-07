//! Recorded call completion and literal input-to-visible-state observations. No live clock or payload is printed.
use crate::{Event,Kind,Reader,invalid};
use messages::{api::{self,Envelope,Outcome},wire::Cursor};
use std::{collections::BTreeMap,io::{self,Read,Write}};

type Key=(String,bool,u64,u64,Option<u64>);
type Object=(String,bool,u64,u32);
#[derive(Clone)]
struct Row { record:u64,clock:u64,stream:String,incoming:bool,route:u64,call:u64,command:String,object:Option<u32> }
struct Pending { row:Row,text:Option<String>,seen:usize }

impl Row {
    fn write(&self, result:Option<(u64,u64)>,status:&str,out:&mut impl Write)->io::Result<()> {
        let quoted=|v:&str|codegen::json::Json::Text(v.to_owned()).write();
        let (record,ns)=match result {
            Some((record,clock))=>(record.to_string(),clock.checked_sub(self.clock).ok_or_else(||invalid("latency clock went backwards"))?.to_string()),
            None=>("null".into(),"null".into()),
        };
        write!(out,"{{\"metric\":\"{}\",\"record\":{},\"result\":{},\"clock\":{},\"ns\":{},\"stream\":{},\"direction\":\"{}\",\"route\":{},\"call\":{},\"command\":{}",
            if self.object.is_some() {"input"} else {"call"},self.record,record,self.clock,ns,quoted(&self.stream),if self.incoming {"in"} else {"out"},self.route,self.call,quoted(&self.command))?;
        if let Some(object)=self.object { write!(out,",\"object\":{object}")?; }
        writeln!(out,",\"status\":{}}}",quoted(status))
    }
}

fn flush(pending:&mut BTreeMap<Key,Pending>,stream:Option<&str>,out:&mut impl Write)->io::Result<()> {
    let keys:Vec<_>=pending.keys().filter(|k|stream.is_none_or(|s|k.0==s)).cloned().collect();
    for key in keys {
        let p=pending.remove(&key).unwrap();
        p.row.write(None,if p.row.object.is_none() {"unfinished"} else if p.text.is_some() {"unobserved"} else {"nonliteral"},out)?;
    }
    Ok(())
}

fn end(pending:&mut BTreeMap<Key,Pending>,views:&mut BTreeMap<Object,(u64,String)>,key:&Object,out:&mut impl Write)->io::Result<()> {
    views.remove(key);
    let keys:Vec<_>=pending.iter().filter(|(_,p)|p.row.stream==key.0&&p.row.incoming==key.1&&p.row.route==key.2&&p.row.object==Some(key.3)).map(|(k,_)|k.clone()).collect();
    for key in keys { pending.remove(&key).unwrap().row.write(None,"closed",out)?; }
    Ok(())
}

/// Decode the existing pty cell-text markers; spacing is retained, wide tails are implicit.
fn text(bytes:&[u8])->Option<String> {
    let mut c=Cursor::new(bytes);let mut out=String::new();
    for _ in 0.. {
        let Some(marker)=c.byte() else {break};
        match marker {
            0|3=>out.push(' '),
            1|4=>out.push_str(std::str::from_utf8(c.bytes()?).ok().filter(|s|!s.is_empty())?),
            _=>{
                let first=if marker==2||marker==5 { c.byte()? } else { marker };
                let size=if first<128 {1} else {usize::try_from(first.leading_ones()).ok().filter(|n|(2..=4).contains(n))?};
                let mut bytes=vec![first];bytes.extend_from_slice(c.take(size-1)?);
                let value=std::str::from_utf8(&bytes).ok()?;
                if (marker==5)!=(value.chars().next()?<' ') { return None; }
                out.push_str(value);
            }
        }
    }
    Some(out)
}

/// JSONL timing metadata, with source record indices and nanosecond durations. Only literal new screen content is
/// evidence of an input effect; controls, unchanged screens and absent echoes remain explicitly unmeasured.
pub fn latency(input:impl Read,limit:usize,mut out:impl Write)->io::Result<()> {
    let mut reader=Reader::new(input,limit)?;
    let mut kinds=BTreeMap::new();let mut pending=BTreeMap::<Key,Pending>::new();
    let mut views=BTreeMap::<Object,(u64,String)>::new();
    for record in 0.. {
        let Some(entry)=reader.next()? else {break};
        let stream=&entry.stream;
        let incoming=matches!(entry.event,Event::Read(..));
        let bytes=match &entry.event {
            Event::Open(open)=>{kinds.insert(stream.clone(),open.kind);continue},
            Event::Close=>{flush(&mut pending,Some(stream),&mut out)?;kinds.remove(stream);views.retain(|k,_|k.0!=*stream);continue},
            Event::Read(bytes,_)|Event::Write(bytes,_) if kinds.get(stream)==Some(&Kind::FRAMES)=>bytes,
            _=>continue,
        };
        if entry.error.is_some() {continue}
        let body=Cursor::new(bytes).bytes().expect("Reader checked frame");
        match Envelope::decode(body).expect("Reader checked envelope") {
            Envelope::Call(call)=>{
                let key=(stream.clone(),incoming,call.route,call.call,None);
                let row=Row {record,clock:entry.clock,stream:stream.clone(),incoming,route:call.route,call:call.call,
                    command:crate::inspect::name((call.part,call.command)),object:None};
                if pending.contains_key(&key) {return Err(invalid("duplicate latency call"))}
                pending.insert(key.clone(),Pending {row:row.clone(),text:None,seen:0});
                let Some(api::Command::Pty(command))=api::Command::read(call.part,call.command,&call.params) else {continue};
                let (object,literal)=match command {
                    api::command::Pty::Send(p)=>(p.object,String::from_utf8(p.bytes).ok()),
                    api::command::Pty::Paste(p)=>(p.object,Some(p.text)),
                    api::command::Pty::Key(p)=>(p.object,(!p.composing && p.action.0<=1 && !p.mods.ctrl && !p.mods.alt && !p.mods.command).then_some(p.text)),
                    api::command::Pty::Open(p)=>{end(&mut pending,&mut views,&(stream.clone(),incoming,call.route,p.object),&mut out)?;continue},
                    api::command::Pty::Close(p)=>{end(&mut pending,&mut views,&(stream.clone(),incoming,call.route,p.object),&mut out)?;continue},
                    _=>continue,
                };
                let literal=literal.map(|s|s.trim_matches(['\r','\n']).to_owned()).filter(|s|!s.is_empty()&&!s.chars().any(char::is_control));
                let mut seen=literal.as_ref().and_then(|s|views.get(&(stream.clone(),incoming,call.route,object)).map(|(_,v)|v.matches(s.as_str()).count())).unwrap_or(0);
                for p in pending.values().filter(|p|p.row.object==Some(object)&&p.row.stream==*stream&&p.row.incoming==incoming&&p.row.route==call.route&&p.text==literal) {seen=seen.max(p.seen+1)}
                pending.insert((key.0,key.1,key.2,key.3,Some(record)),Pending {row:Row {object:Some(object),..row},text:literal,seen});
            }
            Envelope::Result(result)=>{
                if let Some(p)=pending.remove(&(stream.clone(),!incoming,result.route,result.call,None)) {
                    p.row.write(Some((record,entry.clock)),match result.outcome {Outcome::Ok(_)=>"ok",Outcome::Error(_)=>"error",Outcome::Unsupported=>"unsupported",Outcome::Gone=>"gone",Outcome::Unknown(..)=>"unknown"},&mut out)?;
                }
            }
            Envelope::Cancel(cancel)=>{
                if let Some(p)=pending.remove(&(stream.clone(),incoming,cancel.route,cancel.call,None)) {
                    p.row.write(None,"cancelled",&mut out)?;
                    if let Some(input)=pending.remove(&(stream.clone(),incoming,cancel.route,cancel.call,Some(p.row.record))) {input.row.write(None,"cancelled",&mut out)?}
                }
            }
            Envelope::Notify(n)=>{
                let Some(api::Notify::Pty(api::notify::Pty::State(update)))=api::Notify::read(n.part,n.notify,&n.data) else {continue};
                let key=(stream.clone(),!incoming,n.route,update.object);
                if views.get(&key).is_some_and(|(version,_)|*version>=update.version) {continue}
                let Some(state)=update.state else {end(&mut pending,&mut views,&key,&mut out)?;continue};
                let Some(lines)=state.lines.iter().map(|line|text(&line.text).map(|mut t|{if !line.wrapped {t.push('\n')}t})).collect::<Option<Vec<_>>>() else {continue};
                let value=lines.concat();
                let matched:Vec<_>=pending.iter().filter(|(_,p)|p.row.object==Some(update.object)&&p.row.stream==*stream&&p.row.incoming==!incoming&&p.row.route==n.route&&p.text.as_ref().is_some_and(|s|value.matches(s.as_str()).count()>p.seen)).map(|(k,_)|k.clone()).collect();
                for key in matched {pending.remove(&key).unwrap().row.write(Some((record,entry.clock)),"visible",&mut out)?}
                views.insert(key,(update.version,value));
            }
            _=>{},
        }
    }
    flush(&mut pending,None,&mut out)
}

#[cfg(test)]
#[path = "latency.test.rs"]
mod tests;
