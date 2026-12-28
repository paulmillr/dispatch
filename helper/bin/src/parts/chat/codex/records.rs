//! Codex's native rollout lines in the current generated Chat shapes.
//! Native line offsets and turn context belong to the bounded transcript reader, not the helper wire.
use json::Json;
use messages::api::{self, ChatKind, ChatPatch, ChatRecord, ChatValue};
use std::io;
use crate::chat::Parsed;

/// Rollout text follows the native Foundation limit; RPC streams keep their separate64 limit.
fn metadata(bytes:&[u8])->io::Result<Json> {super::super::json::read_with(bytes,512)}

pub(super) fn decode(bytes:&[u8])->io::Result<Json> {
    fn last(value:&mut Json) {
        match value {
            Json::Object(fields)=>{
                let mut names=std::collections::BTreeSet::new();
                fields.reverse();fields.retain(|(name,_)|names.insert(name.clone()));fields.reverse();
                for (_,value) in fields {last(value)}
            },Json::List(values)=>for value in values {last(value)},_=>{},
        }
    }
    let mut value=metadata(bytes)?;last(&mut value);Ok(value)
}

// Native record decoding follows Foundation's last duplicate key; routing metadata follows the first.
fn get<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    match value { Json::Object(fields) => fields.iter().rev().find(|(name,_)| name==key).map(|(_,v)|v), _=>None }
}
fn text<'a>(value: &'a Json, key: &str) -> Option<&'a str> { get(value,key).and_then(Json::text) }
fn key(bytes: &[u8]) -> String { messages::sha256::hash(bytes).iter().map(|byte|format!("{byte:02x}")).collect() }
fn printable(value: Option<&Json>) -> String { value.map_or_else(String::new,|v|v.text().map(str::to_owned).unwrap_or_else(||v.write_pretty(false))) }
pub(crate) fn content(value: Option<&Json>) -> String {
    let Some(value)=value else {return String::new()};
    if let Some(text)=value.text(){return text.into()}
    let Some(values)=value.list() else {return String::new()};
    if values.iter().any(|v|!matches!(v,Json::Object(_))){return String::new()}
    values.iter().filter_map(|v|text(v,"text")).collect::<Vec<_>>().join("\n")
}
fn images(value: &Json) -> Vec<Option<String>> {
    if let Some(items)=get(value,"content").and_then(Json::list) {
        items.iter().filter_map(|v|match text(v,"type")? {
            "local_image"|"localImage"=>Some(text(v,"path").map(str::to_owned)),
            "image"|"input_image"=>Some(None),_=>None,
        }).collect()
    }else{
        get(value,"local_images").and_then(Json::list).into_iter().flatten().map(|v|v.text().map(str::to_owned))
            .chain(get(value,"images").and_then(Json::list).into_iter().flatten().map(|_|None)).collect()
    }
}
fn turn(value:&Json)->Option<&str> {
    [get(value,"root_turn_id"),get(value,"turn_id"),get(value,"internal_chat_message_metadata_passthrough").and_then(|v|get(v,"turn_id"))]
        .into_iter().flatten().find_map(Json::text)
}
fn configuration(root:&Json,session:&str,value:&mut ChatValue) {
    let Some(payload)=get(root,"payload")else{return};
    let applied=match text(root,"type") {
        Some("turn_context")=>text(payload,"model").filter(|s|!s.is_empty()).map(|model|(model,text(payload,"effort"),None,payload)),
        Some("event_msg")if text(payload,"type")==Some("thread_settings_applied")&&text(payload,"thread_id")==Some(session)=>{
            get(payload,"thread_settings").and_then(|settings|text(settings,"model").map(|model|(model,text(settings,"reasoning_effort").or_else(||text(settings,"effort")),Some(text(settings,"service_tier")),settings)))
        },_=>None,
    };
    if let Some((model,effort,tier,settings))=applied {
        value.model=Some(model.into());value.effort=effort.map(str::to_owned);
        if let Some(mode)=get(settings,"collaboration_mode").and_then(|v|text(v,"mode")){value.mode=Some(mode.into())}
        if let Some(tier)=tier {value.fast=tier==Some("priority")}
    }
    if text(root,"type")==Some("event_msg") {
        if text(payload,"type")==Some("token_count") {if let Some(usage)=super::native::usage(payload){value.usage=Some(usage)}}
    }
    if let Some(goal)=goal(root,session) {
        if matches!(goal,Json::Null){value.goal=None}else if let Some(goal)=super::native::goal(goal){value.goal=Some(goal)}
    }
}
/// The goal of a line that is this conversation's goal event.
fn goal<'a>(root:&'a Json,session:&str)->Option<&'a Json> {
    let payload=get(root,"payload")?;
    (text(root,"type")==Some("event_msg")&&text(payload,"type")==Some("thread_goal_updated")&&text(payload,"threadId")==Some(session)).then(||get(payload,"goal")).flatten()
}
pub fn configure(bytes:&[u8],session:&str,value:&mut ChatValue) {if let Ok(root)=decode(bytes){configuration(&root,session,value)}}
pub fn configurable(bytes:&[u8])->bool {
    let Ok(root)=metadata(bytes)else{return false};
    root.get("type").and_then(Json::text)==Some("turn_context")
        ||root.get("type").and_then(Json::text)==Some("event_msg")&&root.get("payload").and_then(|value|value.get("type")).and_then(Json::text)==Some("thread_settings_applied")
}
pub fn activity(bytes:&[u8])->Option<bool> {
    let root=metadata(bytes).ok()?;
    if root.get("type").and_then(Json::text)!=Some("event_msg"){return None}
    match root.get("payload")?.get("type")?.text()? {"task_started"=>Some(true),"task_complete"|"turn_aborted"=>Some(false),_=>None}
}

/// Routing probes retain the first duplicate field, as the original native metadata decoder did.
pub fn context(bytes:&[u8])->Option<(String,bool)> {
    let root=metadata(bytes).ok()?;let payload=root.get("payload")?;
    let turn=[payload.get("root_turn_id"),payload.get("turn_id"),payload.get("internal_chat_message_metadata_passthrough").and_then(|v|v.get("turn_id"))]
        .into_iter().flatten().find_map(Json::text)?;
    Some((turn.into(),payload.get("type").and_then(Json::text)==Some("task_started")))
}

/// The first complete native header supplies identity, version and subagent status.
pub fn identity(bytes:&[u8])->Option<(String,Option<String>,bool)> {
    bytes.split_inclusive(|b|*b==b'\n').find_map(|line|{
        let root=decode(line.strip_suffix(b"\n")?).ok()?;
        if text(&root,"type")!=Some("session_meta"){return None}
        let payload=get(&root,"payload")?;let session=text(payload,"id").or_else(||text(payload,"session_id"))?;
        let subagent=get(payload,"source").is_some_and(|v|v.text()==Some("subagent")||get(v,"subagent").is_some());
        Some((session.into(),text(payload,"cli_version").map(str::to_owned),subagent))
    })
}

/// Persisted async questions use native item IDs; user answer records retire their forms.
fn questions(root:&Json,session:&str,value:&mut ChatValue,seen:&mut std::collections::BTreeSet<(String,String)>) {
    if text(root,"type")!=Some("event_msg"){return}
    let Some(payload)=get(root,"payload")else{return};
    let item=get(payload,"item");
    let answer=if text(payload,"type")==Some("user_message"){text(payload,"message").map(str::to_owned)}
        else if text(payload,"type")==Some("item_completed")&&item.is_some_and(|item|text(item,"type")==Some("UserMessage")){Some(content(item.and_then(|item|get(item,"content"))))}else{None};
    if let Some(answer)=answer {
        value.interactions.retain(|interaction|!interaction.questions.iter().all(|question|answer.contains(&format!("> {}",question.text)))
            &&!(answer.starts_with("Answers to your questions:\n")&&interaction.questions.iter().all(|question|answer.contains(&question.text))));
        return
    }
    if text(payload,"type")!=Some("item_completed")||text(payload,"thread_id")!=Some(session){return}
    let Some(item)=item.filter(|item|text(item,"type")==Some("AgentMessage"))else{return};
    let Some(id)=text(item,"id").filter(|id|!id.is_empty())else{return};
    let turn=turn(payload).unwrap_or("history");
    let params=Json::Object(vec![("threadId".into(),Json::Text(session.into())),("turnId".into(),Json::Text(turn.into())),("item".into(),item.clone())]);
    let Some(form)=super::native::Questions::optional(&params)else{return};
    if !seen.insert((turn.into(),id.into()))||value.interactions.iter().any(|interaction|interaction.turn==form.turn&&interaction.questions==form.questions){return}
    value.interactions.push(form);
}

/// What a compaction says in the transcript, from the rollout as from the App Server.
pub const COMPACTED:&str="Conversation compacted";

/// Projection preserves source offsets. The generic manager owns page budgets, record limits and cursors.
pub fn records<'a>(lines:impl IntoIterator<Item=(u64,&'a[u8])>,session:&str,context:Option<&str>)->io::Result<(Parsed,Option<u64>)> {
    let mut value=ChatValue{key:"codex".into(),harness:"Codex".into(),conversation:Some(session.into()),..Default::default()};
    let mut items:Vec<(u64,chat::Item)>=Vec::new();let mut current=context.unwrap_or("history").to_owned();
    let mut review:Option<String>=None;let mut prompt:Option<(String,String)>=None;let mut visible=0;
    let mut process=std::collections::BTreeMap::new();
    let mut seen=std::collections::BTreeSet::new();
    let mut trimmed=false;let mut updated=None;
    for (offset,bytes) in lines {
        let bytes=bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let Ok(root)=decode(bytes)else{continue};
        if text(&root,"type")==Some("session_meta") {
            let payload=get(&root,"payload").ok_or(io::ErrorKind::InvalidData)?;
            if text(payload,"id").or_else(||text(payload,"session_id"))!=Some(session){return Err(io::ErrorKind::PermissionDenied.into())}
            value.version=text(payload,"cli_version").map(str::to_owned);continue;
        }
        configuration(&root,session,&mut value);if goal(&root,session).is_some(){updated=Some(offset);}
        questions(&root,session,&mut value,&mut seen);
        let Some(payload)=get(&root,"payload").filter(|v|matches!(v,Json::Object(_)))else{continue};
        if let Some(turn)=turn(payload){current=turn.into()}
        if let Some(turn)=&review{current=turn.clone()}
        let mut item=chat::Item{record:ChatRecord{turn:Some(current.clone()),kind:ChatKind(6),time_ms:text(&root,"timestamp").and_then(crate::parts::chat::date::parse),..Default::default()},..Default::default()};
        let tag=text(payload,"type").unwrap_or("");
        match text(&root,"type") {
            Some("event_msg")=>match tag {
                "task_started"=>{value.busy=true;item.record.kind=ChatKind(0);if let Some(n)=get(payload,"started_at").and_then(Json::number){item.record.time_ms=crate::parts::chat::date::seconds(n)}},
                "task_complete"|"turn_aborted"=>{value.busy=false;item.record.kind=ChatKind(1);if let Some(n)=get(payload,"completed_at").and_then(Json::number){item.record.time_ms=crate::parts::chat::date::seconds(n)}
                    // A turn that failed (a refusal, a model or connection error) says why in the transcript, before its end: a
                    // notice, never the agent's attention, which only a prompt the terminal answers raises (upstream 0.1.10 history.rs).
                    if let Some(message)=get(payload,"error").and_then(|error|text(error,"message")).filter(|message|!message.trim().is_empty()) {
                        let notice=chat::Item{record:ChatRecord{id:format!("turn-error:{current}"),turn:Some(current.clone()),kind:ChatKind(6),text:message.into(),title:crate::parts::chat::ERROR.into(),time_ms:item.record.time_ms,..Default::default()},..Default::default()};
                        if items.len()==400 {items.remove(0);trimmed=true;}
                        items.push((offset,notice));
                    }
                },
                "user_message"|"agent_message"=>{
                    item.record.text=text(payload,"message").unwrap_or_default().into();
                    item.record.kind=ChatKind(if tag=="user_message"{2}else{3});
                },
                "agent_reasoning"=>{
                    let Some(text)=text(payload,"text").filter(|s|!s.is_empty())else{continue};
                    item.record.kind=ChatKind(4);item.record.text=text.into();item.record.title="Reasoning summary".into();
                },
                "item_completed"=>{
                    let Some(native)=get(payload,"item")else{continue};
                    match text(native,"type") {
                        Some("EnteredReviewMode")=>{review=Some(current.clone());value.busy=true;item.record.kind=ChatKind(0)},
                        Some("ExitedReviewMode")=>{review=None;value.busy=false;item.record.kind=ChatKind(1)},
                        Some(kind@("UserMessage"|"AgentMessage"))=>{
                            item.record.text=content(get(native,"content"));item.record.kind=ChatKind(if kind=="UserMessage"{2}else{3});
                            if kind=="AgentMessage"{item.record.id=text(native,"id").unwrap_or_default().into()}
                        },
                        Some("Reasoning")=>{
                            item.record.text=get(native,"summary_text").and_then(Json::list).into_iter().flatten().filter_map(Json::text).collect::<Vec<_>>().join("\n");
                            if item.record.text.is_empty(){continue}item.record.kind=ChatKind(4);item.record.title="Reasoning summary".into();item.record.id=text(native,"id").unwrap_or_default().into();
                        },
                        _=>{let Some(mut tool)=super::tools::item(native,false)else{continue};tool.record.turn=Some(current.clone());tool.record.time_ms=item.record.time_ms;if let Some(id)=text(native,"process_id"){process.insert(tool.record.id.clone(),id.to_owned());}item=tool},
                    }
                },
                "patch_apply_begin"|"patch_apply_end"=>{
                    let Some(id)=text(payload,"call_id")else{continue};let Some(changes)=get(payload,"changes")else{continue};
                    let status=text(payload,"status").unwrap_or(if matches!(get(payload,"success"),Some(Json::Bool(false))){"failed"}else{"completed"});
                    let Some(mut patch)=super::tools::patch(id,changes,if tag=="patch_apply_begin"{"applying"}else{status})else{continue};
                    patch.record.turn=Some(current.clone());patch.record.time_ms=item.record.time_ms;
                    patch.output=["stdout","stderr"].into_iter().filter_map(|key|text(payload,key)).collect::<Vec<_>>().join("\n");item=patch;
                },_=>continue,
            },
            Some("response_item")=>match tag {
                "message"=>{
                    if text(payload,"role")!=Some("assistant")||text(payload,"channel")==Some("analysis"){continue}
                    item.record.kind=ChatKind(3);item.record.id=text(payload,"id").unwrap_or_default().into();item.record.text=content(get(payload,"content"));
                },
                "reasoning"=>{
                    item.record.text=content(get(payload,"summary"));if item.record.text.is_empty(){continue}
                    item.record.kind=ChatKind(4);item.record.id=text(payload,"id").unwrap_or_default().into();item.record.title="Reasoning summary".into();
                },
                "function_call"|"custom_tool_call"|"function_call_output"|"custom_tool_call_output"=>{
                    let id=text(payload,"call_id").or_else(||text(payload,"id")).map(str::to_owned).unwrap_or_else(||key(bytes));
                    item.record.id=format!("tool-{id}");item.record.kind=ChatKind(5);item.record.completed=tag.ends_with("_output");
                    if item.record.completed{item.output=printable(get(payload,"output"))}else{item.record.text=printable(get(payload,"arguments").or_else(||get(payload,"input")));item.record.title=text(payload,"name").unwrap_or("Tool").into()}
                },_=>continue,
            },
            Some("compacted")=>item.record.text=COMPACTED.into(),_=>continue,
        }
        if item.record.kind.0==2 {
            let id=match &prompt {Some((last,id))if last==&item.record.text=>id.clone(),_=>format!("user-{}",key(item.record.text.as_bytes()))};
            prompt=Some((item.record.text.clone(),id.clone()));item.record.id=id;
            let source=if tag=="item_completed"{get(payload,"item").unwrap_or(payload)}else{payload};
            (item.record.text,item.record.content)=super::super::attachments::typed(None,&item.record.text,&images(source));
        }
        if item.record.id.is_empty(){item.record.id=key(bytes)}
        if matches!(item.record.kind.0,2..=4){visible+=1}
        if item.record.kind.0==1 {
            for (_,previous) in &mut items {
                if previous.record.turn==item.record.turn&&previous.record.patch.is_some()&&!previous.record.completed{
                    previous.record.patch=Some(ChatPatch(5));previous.record.completed=true;super::tools::decorate(previous);
                }
            }
        }
        if let Some((_,previous))=items.iter_mut().find(|(_,v)|v.record.kind==item.record.kind&&v.record.id==item.record.id&&v.record.turn==item.record.turn) {
            if item.record.text.is_empty(){item.record.text=previous.record.text.clone()}
            if item.record.title.is_empty(){item.record.title=previous.record.title.clone()}
            if item.output.is_empty(){item.output=previous.output.clone()}
            item.record.completed|=previous.record.completed;
            let preview=item.record.patch.is_some_and(|p|matches!(p.0,0|1));
            if item.record.patch.is_none()||preview&&(previous.record.completed||previous.record.patch.is_some_and(|p|p.0==1)&&item.record.patch.is_some_and(|p|p.0==0)) {
                item.record.patch=previous.record.patch;
                if previous.record.patch.is_some(){item.record.documents=previous.record.documents.clone();item.diffs=previous.diffs.clone()}
                else if preview&&previous.record.completed{item.record.patch=Some(ChatPatch(if previous.record.exit_code.is_none_or(|n|n==0){2}else{3}))}
            }
            if previous.record.patch.is_some(){item.record.title="apply_patch".into()}
            if item.record.documents.is_empty(){item.record.documents=previous.record.documents.clone();item.diffs=previous.diffs.clone()}
            if item.record.exit_code.is_none(){item.record.exit_code=previous.record.exit_code}
            item.record.time_ms=previous.record.time_ms.or(item.record.time_ms);super::tools::decorate(&mut item);*previous=item;
        }else{
            super::tools::decorate(&mut item);
            if items.len()==400 {items.remove(0);trimmed=true;}
            items.push((offset,item));
        }
    }
    let before=trimmed.then(||items.first().expect("a capped page retains records").0);
    Ok((Parsed{items:super::tools::coalesce(items,&process),value,context:Some(current),configuration:None,visible,goal:updated,agents:Vec::new(),clocks:Vec::new()},before))
}

/// A resume snapshot and later native notifications share item identities. A late
/// snapshot cannot reopen a completed item; deltas append only to live items.
#[derive(Default)]
pub(super) struct Live { items:Vec<chat::Item>,pub active:Option<bool>,
    /// The thread waits on an approval request (activeFlags waitingOnApproval); the main TUI answers it.
    pub approval:bool }
impl Live {
    pub fn read(&mut self,method:&str,params:&Json)->io::Result<Vec<chat::Item>> {
        if method=="thread/status/changed" {
            let status=params.get("status");
            match status.and_then(|v|v.get("type")).and_then(Json::text){Some("active")=>self.active=Some(true),Some("idle")=>self.active=Some(false),_=>{}}
            self.approval=status.and_then(|v|v.get("activeFlags")).and_then(Json::list).is_some_and(|flags|flags.iter().any(|flag|flag.text()==Some("waitingOnApproval")));
        }
        let turn=params.get("turnId").and_then(Json::text).map(str::to_owned);
        let mut item=if matches!(method,"turn/started"|"turn/completed") {
            let Some(turn)=params.get("turn")else{return Ok(Vec::new())};
            let Some(id)=turn.get("id").and_then(Json::text)else{return Ok(Vec::new())};
            let started=method=="turn/started";
            chat::Item{record:ChatRecord{id:format!("{method}:{id}"),turn:Some(id.into()),kind:if started{ChatKind::TURN_STARTED}else{ChatKind::TURN_ENDED},
                time_ms:turn.get(if started{"startedAt"}else{"completedAt"}).and_then(Json::number).and_then(crate::parts::chat::date::seconds),completed:true,..Default::default()},..Default::default()}
        }else if matches!(method,"item/started"|"item/completed") {
            let Some(native)=params.get("item")else{return Ok(Vec::new())};
            if native.get("type").and_then(Json::text)==Some("contextCompaction") {
                let Some(id)=native.get("id").and_then(Json::text)else{return Ok(Vec::new())};
                let completed=method=="item/completed";
                chat::Item{record:ChatRecord{id:id.into(),kind:ChatKind(6),text:if completed{COMPACTED.into()}else{String::new()},completed,..Default::default()},..Default::default()}
            }else if let Some(item)=super::tools::item(native,method=="item/started"){item}
            else if native.get("type").and_then(Json::text)==Some("userMessage") {
                let content=native.get("content").and_then(Json::list).map(|parts|parts.iter().filter_map(|p|p.get("text").and_then(Json::text)).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                let id=format!("user-{}",key(content.as_bytes()));
                let (text,content)=super::super::attachments::typed(None,&content,&images(native));
                chat::Item{record:ChatRecord{id,kind:ChatKind::USER,text,content,completed:true,..Default::default()},..Default::default()}
            }else if native.get("type").and_then(Json::text)==Some("agentMessage") {
                let (Some(id),Some(text))=(native.get("id").and_then(Json::text),native.get("text").and_then(Json::text))else{return Ok(Vec::new())};
                chat::Item{record:ChatRecord{id:id.into(),kind:ChatKind::ASSISTANT,text:text.into(),completed:method=="item/completed",..Default::default()},..Default::default()}
            }else{return Ok(Vec::new())}
        }else if method=="item/agentMessage/delta" {
            let (Some(id),Some(delta))=(params.get("itemId").and_then(Json::text),params.get("delta").and_then(Json::text))else{return Ok(Vec::new())};
            let mut item=self.items.iter().find(|item|item.record.id==id).cloned().unwrap_or_else(||chat::Item{record:ChatRecord{id:id.into(),kind:ChatKind::ASSISTANT,..Default::default()},..Default::default()});
            if item.record.completed{return Ok(Vec::new())}
            if item.record.text.len().saturating_add(delta.len())>1_048_576{return Err(io::Error::new(io::ErrorKind::InvalidData,"Native reply exceeded the display limit."))}
            item.record.text.push_str(delta);item
        }else if method=="item/fileChange/patchUpdated" {
            let Some(item)=params.get("itemId").and_then(Json::text).and_then(|id|super::tools::patch(id,params.get("changes")?,"generating"))else{return Ok(Vec::new())};item
        }else{return Ok(Vec::new())};
        if item.record.text.len()>1_048_576{return Err(io::Error::new(io::ErrorKind::InvalidData,"Native reply exceeded the display limit."))}
        if turn.is_some(){item.record.turn=turn}
        if let Some(previous)=self.items.iter_mut().find(|old|old.record.id==item.record.id) {
            if previous.record.completed&&!item.record.completed{return Ok(Vec::new())}
            if *previous==item{return Ok(Vec::new())}
            *previous=item.clone();
        }else{self.items.push(item.clone())}
        Ok(vec![item])
    }
}

/// Nano's archive projection (upstream nanocodex records.rs Projection.saved).
/// Provider-scoped echoed IDs route only to already known rollout turns.
pub fn nano_context(bytes:&[u8])->Option<(String,bool)> {
    let root=metadata(bytes).ok()?;let payload=root.get("payload")?;
    let id=payload.get("root_turn_id").or_else(||payload.get("turn_id"))?.text()?;
    Some((id.into(),payload.get("type").and_then(Json::text)==Some("task_started")||root.get("type").and_then(Json::text)==Some("run.started")))
}
pub fn nano_activity(bytes:&[u8])->Option<bool> {
    let root=metadata(bytes).ok()?;let payload=root.get("payload")?;
    match payload.get("type")?.text()? {"run.started"|"task_started"=>Some(true),"run.completed"|"run.failed"|"task_complete"|"turn_aborted"=>Some(false),_=>None}
}
pub fn nano<'a>(lines:impl IntoIterator<Item=(u64,&'a[u8])>,session:&str,context:Option<&str>)->io::Result<(Parsed,Option<u64>)> {
    let mut value=ChatValue{key:"nanocodex".into(),harness:"Nanocodex".into(),conversation:Some(session.into()),..Default::default()};
    let mut items:Vec<(u64,chat::Item)>=Vec::new();let mut current=context.unwrap_or("history").to_owned();
    let mut started=std::collections::BTreeSet::new();if context.is_some(){started.insert(current.clone());}
    let mut visible=0;let mut trimmed=false;
    for (offset,bytes) in lines {
        let bytes=bytes.strip_suffix(b"\n").unwrap_or(bytes);let Ok(root)=decode(bytes)else{continue};
        let Some(payload)=get(&root,"payload")else{continue};
        match text(&root,"type") {
            Some("session_meta")=>{
                if text(payload,"id")!=Some(session){return Err(io::ErrorKind::PermissionDenied.into())}
                value.version=text(payload,"cli_version").map(str::to_owned);continue;
            },
            Some("turn_context")=>{value.model=text(payload,"model").map(str::to_owned);value.effort=text(payload,"effort").map(str::to_owned);continue},_=>{},
        }
        let tag=text(payload,"type").unwrap_or("");
        let (kind,field)=match tag {
            "input.accepted"|"input_accepted"=>(2,"input"),"user_message"=>(2,"message"),
            "assistant.delta"|"assistant.message"=>(3,"text"),"agent_message"=>(3,"message"),"message"=>(3,"content"),
            "reasoning.summary.delta"=>(4,"text"),"reasoning"=>(4,"summary"),
            "tool.call"|"function_call"=>(5,"arguments"),"custom_tool_call"=>(5,"input"),
            "tool.result"=>(5,"result"),"function_call_output"|"custom_tool_call_output"=>(5,"output"),
            "run.started"|"task_started"=>(0,""),"run.completed"|"run.failed"|"task_complete"|"turn_aborted"=>(1,""),_=>continue,
        };
        if let Some((turn,_))=nano_context(bytes){current=turn;started.insert(current.clone());}
        else if let Some(echoed)=get(payload,"internal_chat_message_metadata_passthrough").and_then(|v|text(v,"turn_id"))&&started.contains(echoed){current=echoed.into();}
        if tag=="message"&&(text(payload,"role")!=Some("assistant")||text(payload,"channel")==Some("analysis")){continue}
        let mut item=chat::Item{record:ChatRecord{id:key(bytes),turn:Some(current.clone()),kind:ChatKind(kind),time_ms:text(&root,"timestamp").and_then(crate::parts::chat::date::parse),..Default::default()},..Default::default()};
        match kind {
            2=>{item.record.text=content(get(payload,field));if item.record.text.is_empty()&&tag!="user_message"{continue}item.record.id=format!("user-{}",key(item.record.text.as_bytes()));},
            3|4=>{item.record.id=text(payload,"id").unwrap_or(&item.record.id).into();item.record.text=content(get(payload,field));if kind==4{item.record.title="Reasoning summary".into()}},
            5=>{
                let call=text(payload,"call_id").or_else(||text(payload,"id")).map(str::to_owned).unwrap_or_else(||key(bytes));
                item.record.id=format!("tool-{call}");
                item.record.completed=tag=="tool.result"||tag.ends_with("_output");
                if item.record.completed {
                    if let Some((_,previous))=items.iter().find(|(_,v)|v.record.id==item.record.id&&v.record.turn==item.record.turn){item=previous.clone();}
                    item.record.completed=true;item.output=printable(get(payload,field));
                }else{item.record.text=printable(get(payload,field));item.record.title=text(payload,"name").unwrap_or("Tool").into();}
                super::tools::decorate(&mut item);
            },0=>value.busy=true,1=>value.busy=false,_=>unreachable!(),
        }
        if matches!(kind,2..=4){visible+=1}
        if let Some((_,previous))=items.iter_mut().find(|(_,v)|v.record.id==item.record.id&&v.record.turn==item.record.turn){*previous=item}
        else {if items.len()==400{items.remove(0);trimmed=true;}items.push((offset,item));}
    }
    let before=trimmed.then(||items.first().unwrap().0);
    Ok((Parsed{items,value,context:Some(current),configuration:None,visible,goal:None,agents:Vec::new(),clocks:Vec::new()},before))
}

#[cfg(test)]
#[path="records.test.rs"]
mod tests;
