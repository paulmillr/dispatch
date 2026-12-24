//! Pi archive selection follows its native parent links, including invisible entries.
use super::{Key,Page,Parsed};
use json::Json;
use std::{collections::VecDeque,io,sync::atomic::AtomicBool};

fn text<'a>(value:&'a Json,key:&str)->Option<&'a str> {value.get(key)?.text()}

/// The turn a page starts in, from the messages above it, newest first: the message that started it, past those that
/// joined it (`pi::Turn`).
#[derive(Default)]
struct Above {start:Option<String>,open:Option<bool>,found:bool}

impl Above {
    fn see(&mut self,id:&str,message:&Json) {
        match text(message,"role") {
            Some("user") if !self.found=>{self.open.get_or_insert(true);self.start=Some(id.into());},
            Some("assistant")=>{
                let ends=super::super::pi::ends(message);
                self.open.get_or_insert(!ends);self.found|=ends&&self.start.is_some();
            },
            _=>{},
        }
    }
    fn turn(self)->super::super::pi::Turn {
        self.start.map_or_else(Default::default,|id|super::super::pi::Turn{id,open:self.open==Some(true)})
    }
}

pub(super) fn read(key:&Key,page:&mut Page,stop:&AtomicBool,attachments:&std::path::Path)->io::Result<Parsed> {
    let mut reader=super::super::pi::Reader::new(&key.session,attachments);
    if page.head.complete&&let Ok(header)=super::super::json::read(&page.head.bytes){reader.parse(&header,&mut |_|{});}
    if reader.session_id().is_none(){return Err(io::Error::new(io::ErrorKind::InvalidData,"Waiting for a compatible Pi session transcript."))}
    let version=super::super::json::read(&page.head.bytes).ok().and_then(|header|header.get("version").and_then(Json::number)).map(|version|version.to_string());
    let mut input:VecDeque<_>=page.lines.iter().rev().filter(|line|line.complete).map(|line|(line.start,line.bytes.clone())).collect();
    let mut expected=if key.earlier.is_none(){key.leaf.clone().unwrap_or_else(||page.cursor.selection.clone())}else{page.cursor.selection.clone()};
    let mut discover=key.earlier.is_none()&&key.leaf.is_none();
    let mut rows=Vec::new();
    let mut retained=0;
    let mut boundary=None;
    let mut above=Above::default();
    let mut leaf=key.leaf.clone().unwrap_or_else(||page.cursor.leaf.clone());
    let mut model=None;
    let mut effort=None;
    let mut busy=None;
    let first=page.reader.prefix(65_536,stop).ok().and_then(|bytes|super::super::pi::first_prompt(&bytes));
    let mut name=None;

    loop {
        let next=match input.pop_front() {
            Some(line)=>Some(line),
            None=>loop {
                match page.older(stop)? {
                    Some(line) if line.complete=>break Some((line.start,line.bytes)),
                    Some(_)=>continue,None=>break None,
                }
            },
        };
        let Some((offset,bytes))=next else {break};
        if offset==0 {continue}
        let Ok(value)=super::super::json::read(&bytes)else{continue};
        if text(&value,"type")==Some("session") {
            // A later header starts another transcript. Its entire suffix is
            // discarded; the original saved header remains the authority.
            rows.clear();retained=0;boundary=None;above=Above::default();leaf=None;
            expected=key.leaf.clone().flatten();discover=key.leaf.is_none();model=None;effort=None;busy=None;name=None;
            continue
        }
        // 0.1.9 history.rs:659-663: the newest session_info names every branch, not only the selected chain.
        if name.is_none()&&text(&value,"type")==Some("session_info") {
            name=Some(text(&value,"name").and_then(super::super::pi::title));
        }
        let Some((id,parent))=super::super::pi::entry(&value)else{continue};
        if discover {leaf=Some(id.to_owned());expected=leaf.clone();discover=false;}
        if expected.as_deref()!=Some(id){continue}
        expected=parent.map(str::to_owned);
        if effort.is_none()&&text(&value,"type")==Some("thinking_level_change") {
            effort=text(&value,"thinkingLevel").map(str::to_owned);
        }
        let message=value.get("message");
        if model.is_none() {
            let settings=if text(&value,"type")==Some("model_change") {
                Some((text(&value,"provider"),text(&value,"modelId")))
            }else{message.filter(|v|text(v,"role")==Some("assistant")).map(|v|(text(v,"provider"),text(v,"model")))};
            if let Some((provider,Some(name)))=settings&& !name.is_empty() {
                model=Some(match provider.filter(|provider|!provider.is_empty()) {
                    Some(provider)=>format!("{provider}/{name}"),None=>name.into(),
                });
            }
        }
        if busy.is_none()&&let Some(message)=message {
            busy=Some(text(message,"role")!=Some("assistant")||!super::super::pi::ends(message));
        }
        if boundary.is_some() {
            if let Some(message)=message {above.see(id,message);}
        }else{
            retained+=bytes.len();rows.push((offset,bytes));
            if rows.len()>=200||retained>=2*1024*1024 {
                boundary=Some((offset,expected.clone()));
            }
        }
    }
    if expected.is_some()&&above.start.is_none() {
        return Err(io::Error::new(io::ErrorKind::InvalidData,"Pi transcript parent chain is incomplete"))
    }
    reader.begin(above.turn());
    let mut parsed=Parsed::default();
    for (offset,bytes) in rows.into_iter().rev() {
        if let Ok(value)=super::super::json::read(&bytes) {
            parsed.items.extend(reader.parse(&value,&mut |_|{}).into_iter().map(|item|(offset,item)));
        }
    }
    if let Some((offset,Some(parent)))=boundary {
        page.before=offset;page.cursor.selection=Some(parent);
    }else{page.before=0;page.cursor.selection=None;}
    page.cursor.leaf=leaf.clone();
    parsed.context=reader.context();
    parsed.value=messages::api::ChatValue{harness:"Pi".into(),key:"pi".into(),
        conversation:reader.session_id().map(str::to_owned),title:name.flatten().or(first),model:model.or(reader.model),
        effort:effort.or(reader.effort.clone()),busy:busy.unwrap_or(false),leaf,version,..Default::default()};
    parsed.visible=parsed.items.iter().filter(|(_,item)|matches!(item.record.kind.0,2..=4)).count();
    Ok(parsed)
}
