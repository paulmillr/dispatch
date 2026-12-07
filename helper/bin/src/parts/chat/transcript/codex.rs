//! Codex's native page policy over the shared bounded observed line reader.
use super::{Key,Page,Parsed};
use crate::parts::chat::{codex::records,paging::Line};
use std::{io,sync::atomic::AtomicBool};

fn boundary(lines:&mut Vec<Line>,context:fn(&[u8])->Option<(String,bool)>) {
    // Native TranscriptPaging prefers a turn beginning in the first forty
    // lines; its excluded prefix remains reachable through the earlier cursor.
    if lines.len()>=40&&let Some(at)=lines[..40].iter()
        .position(|line|line.complete&&context(&line.bytes).is_some_and(|(_,starts)|starts)) {
        lines.drain(..at);
    }
}

pub(super) fn read(key:&Key,page:&mut Page,stop:&AtomicBool)->io::Result<Parsed> {
    let nano=key.harness=="nanocodex";
    let context:fn(&[u8])->Option<(String,bool)>=if nano{records::nano_context}else{records::context};
    let sample:fn(&[u8])->Option<bool>=if nano{records::nano_activity}else{records::activity};
    let project=|lines:Vec<(u64,&[u8])>,session:&str,context:Option<&str>|if nano{records::nano(lines,session,context)}else{records::records(lines,session,context)};

    let Some((session,version,_))=records::identity(&page.head.bytes)else{return Ok(Parsed::default())};
    if session!=key.session {return Err(io::Error::new(io::ErrorKind::InvalidData,"Transcript belongs to another Codex session"))}
    let mut lines=std::mem::take(&mut page.lines);
    boundary(&mut lines,context);
    page.before=lines.first().map_or(0,|line|line.start);
    page.rewind(page.before)?;
    let mut bytes=lines.iter().map(|line|line.end-line.start).sum::<u64>();
    if key.earlier.is_some() {
        for _ in 1..3 {
            let (parsed,_)=project(lines.iter().filter(|line|line.complete).map(|line|(line.start,line.bytes.as_slice())).collect(),&session,None)?;
            if parsed.visible>=12||bytes>=2_097_152||page.before==0 {break}
            let mut previous=Vec::new();
            loop {
                if previous.len()>=200||bytes>=2_097_152 {break}
                let Some(line)=page.older(stop)?else{break};
                bytes+=line.end-line.start;previous.push(line);
            }
            if previous.is_empty(){break}
            previous.reverse();boundary(&mut previous,context);
            page.before=previous.first().map_or(0,|line|line.start);
            page.rewind(page.before)?;
            previous.append(&mut lines);lines=previous;
        }
    }
    let mut contexts=lines.iter().filter(|line|line.complete).map(|line|context(&line.bytes));
    let head=contexts.next().flatten();
    let opens=head.as_ref().is_some_and(|(_,starts)|*starts);
    let first=head.or_else(||contexts.flatten().next());
    let mut turn=first.filter(|(_,starts)|!*starts).map(|(turn,_)|turn);
    let mut known=opens||turn.is_some();
    let mut configuration=lines.iter().any(|line|line.complete&&records::configurable(&line.bytes));
    let mut activity=lines.iter().any(|line|line.complete&&sample(&line.bytes).is_some());
    let mut configured=None;
    let mut busy=None;
    // What it reads back for is kept for the next read of a grown rollout (`grow`), and goes no further than CAP.
    let floor=page.floor(key);
    page.keeping=true;
    loop {
        if known&&(key.earlier.is_some()||(configuration&&activity)){break}
        let Some(line)=page.older(stop)?.filter(|line|line.start>=floor) else{break};
        if !line.complete{continue}
        if !known&&let Some((id,_))=context(&line.bytes) {turn=Some(id);known=true;}
        if key.earlier.is_none() {
            if !configuration&&records::configurable(&line.bytes) {configuration=true;configured=Some(line.bytes.clone());}
            if !activity&&let Some(value)=sample(&line.bytes){activity=true;busy=Some(value);}
        }
    }
    page.keeping=false;
    let (mut parsed,trimmed)=project(std::iter::once((0,page.head.bytes.as_slice()))
        .chain(lines.iter().filter(|line|line.complete&&line.start!=0).map(|line|(line.start,line.bytes.as_slice()))).collect(),&session,turn.as_deref())?;
    if let Some(before)=trimmed {page.before=before;}
    parsed.value.version=version;
    if let Some(configuration)=configured {records::configure(&configuration,&session,&mut parsed.value);}
    if let Some(busy)=busy {parsed.value.busy=busy;}
    page.lines=lines;
    Ok(parsed)
}
