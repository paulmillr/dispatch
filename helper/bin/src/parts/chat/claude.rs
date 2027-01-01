//! Claude's native JSONL history, including invisible parent links. No filesystem or runtime effects.
use json::Json;
use messages::api::{self,ChatKind};
use std::{collections::{BTreeMap,BTreeSet,VecDeque},io,path::{Path,PathBuf}};
mod identity;
pub(crate) mod limits;
pub(super) mod discovery;
pub(crate) mod subagents;

use super::tool::text;
/// The commands a Claude chat lists (0.1.9 helper/harnesses/claude harness.rs `commands`): `/btw` and `/side` open
/// Dispatch's side conversation, the rest go to Claude as typed.
pub(super) fn commands()->Vec<String> {
    ["/btw","/side","/terminal","/model","/effort","/init","/clear","/compact","/resume","/help","/exit","/quit"].into_iter().map(str::to_owned).collect()
}

fn yes(value:Option<&Json>)->bool {matches!(value,Some(Json::Bool(true)))}
fn unsigned(value:&Json)->Option<u64> {
    match value {Json::Number(value)=>(*value).try_into().ok(),Json::Decimal(value)=>value.parse().ok(),_=>None}
}
/// The tokens in the context after a model call, from its record's `usage`.
fn spent(usage:&Json)->Option<u64> {
    matches!(usage,Json::Object(_)).then(||["input_tokens","cache_creation_input_tokens","cache_read_input_tokens","output_tokens"].iter()
        .filter_map(|key|usage.get(key).and_then(unsigned)).fold(0u64,u64::saturating_add))
}
/// A subagent's task in one line, at most 200 characters.
fn task(description:&str)->String {description.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()}
fn content(value:Option<&Json>)->String {
    let Some(value)=value else {return String::new()};
    if let Some(text)=value.text() {return text.into()}
    value.list().into_iter().flatten().filter_map(|block|match text(block,"type") {
        Some("text")=>text(block,"text"),Some("image")=>Some("[Image]"),_=>None,
    }).collect::<Vec<_>>().join("\n")
}
/// What the user sent in a prompt's text: Claude Code 2.1.330 records some pastes (Dispatch
/// types a prompt as a bracketed paste) as `<pasted_content id="X">`, a line break, the pasted
/// text, a line break and `</pasted_content id="X">`, after an empty line; each such span is its
/// pasted text, and a text that had one loses its surrounding line breaks. Any other text comes
/// back unchanged.
fn unpasted(s: &str) -> String {
    const OPEN: &str = "<pasted_content id=\"";
    if !s.contains(OPEN) { return s.to_owned(); }
    let (mut out, mut rest, mut found) = (String::new(), s, false);
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let span = after.find("\">\n").and_then(|end| {
            let id = &after[..end];
            let body = &after[end + 3..];
            let close = format!("\n</pasted_content id=\"{id}\">");
            let valid = !id.is_empty() && !id.contains(['"', '\n']);
            valid.then(|| body.find(&close).map(|inner| (&body[..inner], &body[inner + close.len()..]))).flatten()
        });
        let Some((pasted, tail)) = span else {
            out.push_str(&rest[..start + OPEN.len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..start]);
        out.push_str(pasted);
        (rest, found) = (tail, true);
    }
    out.push_str(rest);
    if found { out.trim_matches('\n').to_owned() } else { out }
}
/// Normalize only user prompts, never agent replies or tool results.
fn prompt(value:Option<&Json>)->String { unpasted(&content(value)) }

fn hidden(root:&Json)->bool {yes(root.get("isMeta"))||yes(root.get("isCompactSummary"))}
fn uuid(value:&str)->bool {
    value.len()==36&&value.bytes().enumerate().all(|(at,byte)|if [8,13,18,23].contains(&at) {byte==b'-'} else {byte.is_ascii_hexdigit()})
}
fn document(line:&[u8])->Option<Json> {Json::parse(std::str::from_utf8(line).ok()?).ok()}
/// Some(true): a line the parser can show or name the conversation with (a uuid entry or a title; malformed JSON is
/// kept for the parser to judge). Some(false): a queued task notification, which ends a shell without filling a page.
/// Request logs are left out: a burst of them otherwise filled a page and the chat opened on no message.
pub(super) fn readable(line:&[u8])->Option<bool> {
    let Some(root)=document(line)else{return Some(true)};
    if root.get("uuid").is_some()||Parser::title(&root).is_some(){Some(true)}else{Parser::notification(&root).map(|_|false)}
}
fn item(id:String,kind:ChatKind,time:i64)->chat::Item {
    chat::Item {record:api::ChatRecord {id,kind,time_ms:Some(time),..Default::default()},..Default::default()}
}

pub(crate) struct Parser {
    session:String,
    attachments:PathBuf,
    turn:String,
    parents:BTreeMap<String,String>,
    order:VecDeque<String>,
    pending:VecDeque<(String,String,Vec<chat::Item>,usize,u64)>,
    bytes:usize,
    pub value:api::ChatValue,
    pub configured:Option<String>,
    pub changed:Option<String>,
    /// The newest Bash calls, oldest first: id, description, command and starting time.
    bash:VecDeque<(String,Option<String>,Option<String>,i64)>,
    /// Recent calls that stop a background task (`TaskStop`, earlier `KillShell`): call id and the task it names.
    stops:VecDeque<(String,Option<String>)>,
    /// Subagents the transcript says run, oldest first (upstream 82d7d1c history.rs `launched`): the chat adds those no
    /// SubagentStart reached this helper for (`agents`).
    pub launched:Vec<Launched>,
}

/// A subagent the transcript says runs (upstream 82d7d1c history.rs `Launched`): an Agent call (earlier Task) with no
/// result yet (a foreground agent), or one whose result launched it in the background (`toolUseResult.status`
/// "async_launched", naming its `agentId`) until its task notification or a successful stop.
#[derive(Clone,Debug,PartialEq,Eq,Default)]
pub(crate) struct Launched {
    /// The call that started it.
    pub call:String,
    /// Its agent id, once its result named one.
    pub agent:Option<String>,
    /// The call's `subagent_type` ("general-purpose", Claude's default, when it names none; "agent" when the call lies
    /// before the page).
    pub kind:String,
    /// The call's `description`.
    pub name:Option<String>,
    pub started_ms:Option<u64>,
}

/// Most agents the transcript keeps running at once; the oldest goes past it (upstream history.rs AGENTS).
const AGENTS:usize=64;

/// The running subagents a chat shows (upstream 82d7d1c subagents.rs `merged`): the hooks' (SubagentStart until
/// SubagentStop, id and kind), then those the transcript says run that no hook reached this helper for (a helper
/// started after their SubagentStart: a phone's, after it reconnected), oldest first. `known` is what was read of one by
/// its id. A transcript agent is the hooks' when its agent id is one of theirs or its call is one a hook agent's file names
/// (that hook agent then has the transcript's start and task); a foreground call waiting for its result is taken for a
/// hook agent of its kind whose call is not known. One that started before the agent's process (`since`, a resumed
/// conversation's) ended with that process.
pub(crate) fn agents<'a>(hooks:&[(String,String)],launched:&[Launched],since:Option<u64>,known:impl Fn(&str)->Option<&'a subagents::Known>)->Vec<api::ChatSubagent> {
    let call=|id:&str|known(id).and_then(|known|known.call.as_deref());
    let mut shown:Vec<api::ChatSubagent>=hooks.iter().map(|(id,kind)|{
        let entry=launched.iter().find(|entry|entry.agent.as_deref()==Some(id)||call(id)==Some(entry.call.as_str()));
        let known=known(id);
        api::ChatSubagent{id:id.clone(),kind:kind.clone(),name:known.and_then(|known|known.name.clone()).or_else(||entry?.name.clone()),
            tokens:known.and_then(|known|known.tokens),started_ms:entry.and_then(|entry|entry.started_ms)}
    }).collect();
    for entry in launched {
        let hooked=hooks.iter().any(|(id,_)|entry.agent.as_deref()==Some(id.as_str())||call(id)==Some(entry.call.as_str()))
            ||(entry.agent.is_none()&&hooks.iter().any(|(id,kind)|*kind==entry.kind&&call(id).is_none()));
        let before=since.is_some_and(|since|entry.started_ms.is_some_and(|ms|ms<since));
        if !hooked&&!before{
            let known=entry.agent.as_deref().and_then(&known);
            shown.push(api::ChatSubagent{id:entry.agent.clone().unwrap_or_else(||entry.call.clone()),kind:entry.kind.clone(),
                name:entry.name.clone().or_else(||known?.name.clone()),tokens:known.and_then(|known|known.tokens),started_ms:entry.started_ms});
        }
    }
    // Oldest first; an agent whose start is not known stays where it is among those after.
    shown.sort_by_key(|agent|agent.started_ms.unwrap_or(u64::MAX));
    shown
}

impl Parser {
    pub fn new(session:&str,attachments:&Path)->Self {
        Self {session:session.into(),attachments:attachments.into(),turn:"history".into(),parents:Default::default(),order:Default::default(),
            pending:Default::default(),bytes:0,value:api::ChatValue {harness:"Claude Code".into(),..Default::default()},configured:None,changed:None,bash:Default::default(),stops:Default::default(),launched:Vec::new()}
    }
    /// Preserve running tasks only between reads of the latest page in the same file generation. Older pages keep
    /// their own state and cannot resurrect a task in the live cache.
    pub fn inherit_live(&mut self,other:&Self){self.bash=other.bash.clone();self.stops=other.stops.clone();self.launched=other.launched.clone();self.value.shells=other.value.shells.clone();}
    pub(crate) fn notification(root:&Json)->Option<&str>{
        (text(root,"type")==Some("queue-operation")&&text(root,"operation")==Some("enqueue")).then(||text(root,"content")).flatten().filter(|s|s.contains("<task-notification>"))
    }
    /// A task notification ends every shell and background agent it names (`<task-id>`, an agent's also by its
    /// `<tool-use-id>`, upstream 82d7d1c).
    fn notified(&mut self,s:&str){
        if !s.contains("<task-notification>")||(self.value.shells.is_empty()&&self.launched.is_empty()){return}
        for (open,close) in [("<task-id>","</task-id>"),("<tool-use-id>","</tool-use-id>")] {
            let mut rest=s;
            while let Some((_,after))=rest.split_once(open){
                let Some((id,after))=after.split_once(close)else{break};
                let id=id.trim();
                self.value.shells.retain(|shell|shell.id!=id);
                self.launched.retain(|agent|agent.agent.as_deref()!=Some(id)&&agent.call!=id);
                rest=after;
            }
        }
    }
    /// An Agent call (earlier Task): a foreground agent runs until its result (upstream 82d7d1c).
    fn called(&mut self,call:&str,input:Option<&Json>,time:i64){
        if self.launched.iter().any(|agent|agent.call==call){return}
        let field=|key|input.and_then(|input|text(input,key)).map(str::trim).filter(|s|!s.is_empty());
        if self.launched.len()==AGENTS{self.launched.remove(0);}
        self.launched.push(Launched{call:call.into(),agent:None,kind:field("subagent_type").unwrap_or("general-purpose").into(),name:field("description").map(task),started_ms:u64::try_from(time).ok().filter(|ms|*ms>0)});
    }
    /// An Agent call's result: launched in the background (`async_launched`, naming its `agentId`, in `toolUseResult`
    /// or the result's text) it runs on under that id, else it ended. A launch whose call lies before the page runs from
    /// the result's time (upstream 82d7d1c).
    fn agent_result(&mut self,root:&Json,block:&Json,call:&str,single:bool,time:i64){
        let result=root.get("toolUseResult").filter(|_|single);
        let launched=result.and_then(|r|text(r,"status"))==Some("async_launched");
        let position=self.launched.iter().position(|agent|agent.call==call);
        // The result's text names the launch only for a call known to be an agent's.
        let output=position.map(|_|content(block.get("content"))).unwrap_or_default();
        let agent=result.filter(|_|launched).and_then(|r|text(r,"agentId")).map(str::to_owned).or_else(||{
            output.contains("Async agent launched").then(||output.lines().find_map(|line|line.trim().strip_prefix("agentId:")?.split_whitespace().next().map(str::to_owned))).flatten()
        }).filter(|id|!id.is_empty());
        match (agent,position) {
            (Some(id),Some(at))=>self.launched[at].agent=Some(id),
            (Some(id),None)=>{
                if self.launched.iter().any(|agent|agent.agent.as_deref()==Some(id.as_str())){return}
                if self.launched.len()==AGENTS{self.launched.remove(0);}
                self.launched.push(Launched{call:call.into(),agent:Some(id),kind:"agent".into(),name:None,started_ms:u64::try_from(time).ok().filter(|ms|*ms>0)});
            }
            (None,Some(at))=>{self.launched.remove(at);}
            (None,None)=>{}
        }
    }
    /// A stop call's result (`TaskStop`, earlier `KillShell`): Claude queues no task notification for a shell it
    /// stops, so a successful stop ends the shell it names. A failed one (no such task, already ended) leaves it.
    fn stopped(&mut self,root:&Json,call:&str,failed:bool){
        let Some(at)=self.stops.iter().position(|(id,_)|id==call)else{return};
        let (_,named)=self.stops.remove(at).unwrap_or_default();
        if failed{return}
        let result=root.get("toolUseResult");
        let task=result.and_then(|r|text(r,"task_id").or_else(||text(r,"shell_id"))).map(str::to_owned).or(named);
        if let Some(task)=task{self.value.shells.retain(|shell|shell.id!=task.trim());self.launched.retain(|agent|agent.agent.as_deref()!=Some(task.trim()));}
    }
    fn backgrounded(&mut self,root:&Json,call:&str,time:i64){
        let Some(task)=root.get("toolUseResult").and_then(|v|text(v,"backgroundTaskId")).filter(|s|!s.is_empty())else{return};
        if self.value.shells.iter().any(|shell|shell.id==task){return}
        let (name,command,started)=self.bash.iter().find(|(id,..)|id==call).map_or((None,None,time),|(_,name,command,time)|(name.clone(),command.clone(),*time));
        self.value.shells.push(api::ChatBackgroundShell{id:task.into(),name,command,started_ms:u64::try_from(started).ok().filter(|ms|*ms>0)});
    }
    /// Share ancestry across pages without replacing a page's model or live turn.
    pub fn inherit(&mut self,other:&Self) {
        for id in &other.order {
            if let Some(turn)=other.parents.get(id) {
                if !self.parents.contains_key(id){self.order.push_back(id.clone());}
                self.parents.insert(id.clone(),turn.clone());
            }
        }
        if self.order.len()>8192 {
            for _ in 0..self.order.len()-8192 {
                self.parents.remove(&self.order.pop_front().unwrap());
            }
        }
    }
    fn accepts(&self,root:&Json)->bool {
        text(root,"sessionId")==Some(self.session.as_str())&&!yes(root.get("isSidechain"))
    }
    pub(super) fn title(root:&Json)->Option<Option<String>> {
        let key=match text(root,"type") {Some("ai-title")=>"aiTitle",Some("custom-title")=>"customTitle",_=>return None};
        Some(text(root,key).map(str::to_owned))
    }
    fn configure(&mut self,root:&Json,message:&Json,id:&str) {
        if let Some(model)=text(message,"model").filter(|model|*model!="<synthetic>") {
            self.value.model=Some(model.into());
            self.value.effort=text(root,"effort").map(str::to_owned);
            self.configured=Some(id.into());self.changed=Some(id.into());
            if let Some(tokens)=message.get("usage").and_then(spent) {
                self.value.usage=Some(api::ChatUsage {last:tokens.try_into().ok(),..Default::default()});
            }
        }
    }
    /// An older native line fills only metadata that the selected page did not establish.
    pub fn earlier(&mut self,line:&[u8])->bool {
        if let Some(root)=document(line)&&self.accepts(&root) {
            if self.value.title.is_none() {self.value.title=Self::title(&root).flatten();}
            if self.configured.is_none()&&text(&root,"type")==Some("assistant")
                &&let (Some(message),Some(id))=(root.get("message"),text(&root,"uuid"))&&text(message,"role")==Some("assistant") {
                self.configure(&root,message,id);
            } else if self.configured.is_none()&&let Some(id)=text(&root,"uuid")
                &&let Some(output)=Self::native_output(&root)&&let Some((model,effort))=switched_model(&output) {
                self.value.model=Some(model);self.value.effort=effort;self.configured=Some(id.into());
            }
        }
        self.value.title.is_some()&&self.configured.is_some()
    }
    /// A preceding turn for the manager's bounded backward context probe.
    pub fn context(&self,line:&[u8])->Option<(String,bool)> {
        let root=document(line)?;
        if !self.accepts(&root) {return None}
        let own=Self::user(&root);
        let result=text(&root,"type")==Some("user")&&root.get("message").and_then(|message|message.get("content")).and_then(Json::list)
            .is_some_and(|blocks|blocks.iter().any(|block|text(block,"type")==Some("tool_result")));
        if own {Some((text(&root,"promptId").or_else(||text(&root,"uuid"))?.into(),true))}
        else if result {Some((text(&root,"promptId")?.into(),false))} else {None}
    }
    pub fn page<'a>(&mut self,lines:impl IntoIterator<Item=(u64,&'a [u8])>,context:Option<&str>)->io::Result<crate::chat::Parsed> {
        let lines=lines.into_iter().collect::<Vec<_>>();
        let ids=lines.iter().filter_map(|(_,line)|document(line)).filter_map(|root|text(&root,"uuid").map(str::to_owned)).collect::<BTreeSet<_>>();
        self.pending.clear();self.bytes=0;self.turn=context.unwrap_or("history").into();
        let mut items=Vec::new();
        for (offset,line) in lines {
            let Some(root)=document(line) else {continue};
            if yes(root.get("isSidechain")) {continue}
            let Some(session)=text(&root,"sessionId") else {continue};
            if !uuid(session)||text(&root,"type").is_none() {continue}
            if session!=self.session {
                self.pending.clear();self.bytes=0;
                return Err(io::Error::new(io::ErrorKind::InvalidData,"Transcript belongs to another Claude session"));
            }
            self.value.conversation=Some(session.into());
            if self.value.version.is_none() {self.value.version=text(&root,"version").map(str::to_owned);}
            if let Some(notification)=Self::notification(&root){self.notified(notification);continue}
            if let Some(title)=Self::title(&root) {self.value.title=title.or(self.value.title.take());continue}
            let Some(id)=text(&root,"uuid") else {continue};
            self.located(&root,&mut items);
            let parent=text(&root,"parentUuid");
            let records=self.parse(&root,id);
            let turn=if Self::user(&root) {Some(text(&root,"promptId").unwrap_or(id).to_owned())} else {
                parent.and_then(|parent|self.parents.get(parent).cloned()).or_else(||parent.is_none().then(||self.turn.clone()))
                    .or_else(||parent.filter(|parent|!ids.contains(*parent)).and(context.map(str::to_owned)))
            };
            if let Some(turn)=turn {self.route(id,&turn,records,offset,&mut items)}
            else if let Some(parent)=parent {
                if self.pending.len()==400||line.len()>4_194_304-self.bytes {
                    return Err(io::Error::new(io::ErrorKind::InvalidData,"Claude parent chain exceeds its native bound"));
                }
                self.bytes+=line.len();self.pending.push_back((id.into(),parent.into(),records,line.len(),offset));
            }
            for _ in 0..self.pending.len() {
                let Some(at)=self.pending.iter().position(|(_,parent,_,_,_)|self.parents.contains_key(parent)) else {break};
                let (id,parent,records,size,offset)=self.pending.remove(at).unwrap();self.bytes-=size;
                let turn=self.parents[&parent].clone();self.route(&id,&turn,records,offset,&mut items);
            }
        }
        // The assistant (or interrupt) ends the turn immediately. A later duration on the same turn records its
        // durable reply time, not another end. A duration alone still ends the turn (including a page cut at it).
        let mut ends=BTreeMap::new();
        let mut merged:Vec<(u64,chat::Item)>=Vec::with_capacity(items.len());
        for (offset,item) in items {
            if item.record.kind==ChatKind::TURN_ENDED&&let Some(turn)=item.record.turn.as_ref().filter(|turn|turn.as_str()!="history") {
                if item.record.activity_ms.is_some() {
                    ends.insert(turn.clone(),merged.len());
                } else if let Some(&index)=ends.get(turn) {
                    let end=&mut merged[index].1.record;
                    end.time_ms=end.time_ms.max(item.record.time_ms);
                    continue
                }
            }
            merged.push((offset,item));
        }
        let items=merged;
        let visible=items.iter().filter(|(_,item)|!matches!(item.record.kind,ChatKind::TURN_STARTED|ChatKind::TURN_ENDED|ChatKind::OUTPUT)).count();
        Ok(crate::chat::Parsed {items,value:self.value.clone(),context:(self.turn!="history").then(||self.turn.clone()),configuration:self.configured.clone(),visible,goal:None,agents:self.launched.clone(),clocks:Vec::new()})
    }
    /// Claude Code keeps a pasted image's data in the user's entry and names its file in a hidden one after it, of the same
    /// prompt (`[Image: source: <path>]`, a text block per image): the images shown for that prompt get their stored paths,
    /// so a client that did not send them can read them. Any other path stays out, as in the text (`stored`).
    fn located(&self,root:&Json,items:&mut [(u64,chat::Item)]) {
        if text(root,"type")!=Some("user")||!yes(root.get("isMeta")) {return}
        let Some(turn)=text(root,"promptId") else {return};
        let blocks=root.get("message").and_then(|message|message.get("content")).and_then(Json::list).unwrap_or_default();
        let paths=blocks.iter().filter_map(|block|text(block,"text")?.strip_prefix("[Image: source: ")?.strip_suffix(']')).collect::<Vec<_>>();
        if paths.is_empty()||paths.len()!=blocks.len() {return}
        let Some((_,item))=items.iter_mut().rev().find(|(_,item)|item.record.kind==ChatKind::USER&&item.record.turn.as_deref()==Some(turn)) else {return};
        let mut images=item.record.content.iter_mut().filter_map(|content|match content {
            messages::api::ChatContent::File(file) if file.image&&file.path.is_none()=>Some(file),_=>None,
        }).collect::<Vec<_>>();
        if images.len()!=paths.len() {return}
        for (file,path) in images.iter_mut().zip(paths) {
            if let Some((_,name))=super::attachments::stored(&self.attachments,path) {
                file.path=Some(path.as_bytes().to_vec());file.name=Some(name.into());
            }
        }
    }
    fn route(&mut self,id:&str,turn:&str,records:Vec<chat::Item>,offset:u64,out:&mut Vec<(u64,chat::Item)>) {
        if !self.parents.contains_key(id) {self.order.push_back(id.into());}
        self.parents.insert(id.into(),turn.into());
        if self.order.len()>8192 {for _ in 0..4096 {self.parents.remove(&self.order.pop_front().unwrap());}}
        for mut item in records {
            if item.record.kind==ChatKind::TOOL&&!self.parents.contains_key(&item.record.id) {
                self.order.push_back(item.record.id.clone());self.parents.insert(item.record.id.clone(),turn.into());
            }
            item.record.turn=Some(turn.into());out.push((offset,item));
        }
    }
    fn user(root:&Json)->bool {
        let Some(message)=root.get("message") else {return false};
        let body=prompt(message.get("content"));
        text(root,"type")==Some("user")&&text(message,"role")==Some("user")&&!hidden(root)
            &&!message.get("content").and_then(Json::list).into_iter().flatten().any(|block|text(block,"type")==Some("tool_result"))
            &&!body.is_empty()&&!Self::command(root,&body)&&!Self::interrupted(&body)
    }
    fn command(root:&Json,body:&str)->bool {
        root.get("promptSource").is_none()&&root.get("origin").is_none()
            &&(body.starts_with("<command-name>")&&body.contains("</command-name>")&&body.contains("<command-message>")
                ||body.starts_with("<local-command-stdout>")&&body.ends_with("</local-command-stdout>")||body=="/compact"||body.starts_with("/compact "))
    }
    fn output(body:&str)->Option<String> {
        let (_,tail)=body.split_once("<local-command-stdout>")?;
        let (raw,_)=tail.split_once("</local-command-stdout>")?;
        let (mut text,mut rest)=(String::new(),raw);
        for _ in 0..raw.len() {
            let Some(at)=rest.find("\u{1b}[") else {break};
            let after=&rest[at+2..];
            let params=after.find(|c:char|!c.is_ascii_digit()&&c!=';'&&c!='?').unwrap_or(after.len());
            let styled=after[params..].starts_with(|c:char|c.is_ascii_alphabetic());
            let end=if styled {at+2+params+1} else {at+2};
            text.push_str(&rest[..if styled {at} else {end}]);rest=&rest[end..];
        }
        text.push_str(rest);Some(text.trim().into())
    }
    fn input(root:&Json,body:&str)->Option<String> {
        if root.get("promptSource").is_some()||root.get("origin").and_then(|value|text(value,"kind"))!=Some("human") {return None}
        let (mut fields,mut rest)=(BTreeMap::new(),body);
        for _ in 0..=body.len() {
            let trimmed=rest.trim_start();if trimmed.is_empty() {break}
            let tag=["command-name","command-message","command-args"].into_iter().find(|tag|trimmed.starts_with(&format!("<{tag}>")))?;
            let close=format!("</{tag}>");let end=trimmed.find(&close)?;
            if fields.insert(tag,&trimmed[tag.len()+2..end]).is_some() {return None}
            rest=&trimmed[end+close.len()..];
        }
        let name=fields.get("command-name").filter(|name|name.starts_with('/'))?;fields.get("command-message")?;
        let args=fields.get("command-args").map_or("",|args|args.trim());
        Some(if args.is_empty() {(*name).into()} else {format!("{name} {args}")})
    }
    fn switch(&mut self,output:&str,id:&str) {
        if let Some((model,effort))=switched_model(output) {
            self.value.model=Some(model);self.value.effort=effort;self.configured=Some(id.into());self.changed=Some(id.into());
        } else if let Some(effort)=switched_effort(output) {self.value.effort=Some(effort);self.changed=Some(id.into());}
    }
    fn native_output(root:&Json)->Option<String> {
        let body=match text(root,"type") {
            Some("system") if text(root,"subtype")==Some("local_command")=>text(root,"content")?.to_owned(),
            Some("user")=>content(root.get("message")?.get("content")),_=>return None,
        };
        Self::command(root,&body).then_some(())?;Self::output(&body)
    }
    fn interrupted(body:&str)->bool {["[Request interrupted by user]","[Request interrupted by user for tool use]"].contains(&body)}
    pub(super) fn parse(&mut self,root:&Json,id:&str)->Vec<chat::Item> {
        let time=super::date::parse(text(root,"timestamp").unwrap_or("")).unwrap_or(0);
        let ended=||item(format!("{id}:ended"),ChatKind::TURN_ENDED,time);
        let live_end=||{let mut end=ended();end.record.activity_ms=end.record.time_ms;end};
        let mut out=Vec::new();
        let kind=text(root,"type");
        if kind==Some("system") {
            match text(root,"subtype") {
                Some("turn_duration")=>{self.value.busy=false;out.push(ended());},
                Some("compact_boundary")=>{
                    let mut record=item(format!("{id}:compacted"),ChatKind::NOTICE,time);
                    record.record.text="Conversation compacted".into();out.push(record);
                }
                Some("local_command")=>if let Some(output)=Self::output(text(root,"content").unwrap_or("")) {
                    self.switch(&output,id);
                    let mut record=item(format!("{id}:output"),ChatKind::OUTPUT,time);
                    record.record.text=output;out.push(record);
                },
                _=>{},
            }
            return out
        }
        if kind==Some("attachment") {
            if let Some(queued)=root.get("attachment")&&text(queued,"type")==Some("queued_command"){self.notified(&prompt(queued.get("prompt")));}
            if let Some(queued)=root.get("attachment")&&text(queued,"type")==Some("queued_command")
                &&text(queued,"commandMode")==Some("prompt")&&queued.get("origin").and_then(|value|text(value,"kind"))==Some("human")
                &&let body=prompt(queued.get("prompt"))&&!body.trim().is_empty() {
                let mut record=item(format!("user-{id}"),ChatKind::USER,time);
                (record.record.text,record.record.content)=super::attachments::project_with(&self.attachments,queued.get("prompt"),&body,unpasted);
                out.push(record);
            }
            return out
        }
        let Some(message)=root.get("message") else {return out};
        let blocks=message.get("content").and_then(Json::list).unwrap_or_default();
        if kind==Some("user")&&text(message,"role")==Some("user") {
            let results=blocks.iter().filter(|block|text(block,"type")==Some("tool_result")).collect::<Vec<_>>();
            for block in &results {
                if let Some(call)=text(block,"tool_use_id") {
                    let mut record=item(format!("tool-{call}"),ChatKind::TOOL,time);
                    record.output=content(block.get("content"));record.record.completed=true;
                    record.record.exit_code=root.get("toolUseResult").and_then(|value|value.get("exitCode")).and_then(Json::number).map(|value|value as i32)
                        .or_else(||yes(block.get("is_error")).then_some(1));
                    if results.len()==1{self.backgrounded(root,call,time);}
                    self.agent_result(root,block,call,results.len()==1,time);
                    self.stopped(root,call,yes(block.get("is_error")));
                    out.push(record);
                }
            }
            let body=prompt(message.get("content"));
            if !results.is_empty()||hidden(root)||body.is_empty() {return out}
            if Self::command(root,&body) {
                if let Some(output)=Self::output(&body) {
                    self.switch(&output,id);
                    let mut record=item(format!("{id}:output"),ChatKind::OUTPUT,time);record.record.text=output;out.push(record);
                }
                return out
            }
            if Self::interrupted(&body) {
                self.value.busy=false;let mut record=live_end();record.record.id=format!("{id}:interrupted");out.push(record);return out
            }
            self.turn=text(root,"promptId").unwrap_or(id).into();self.value.busy=true;
            out.push(item(format!("{id}:started"),ChatKind::TURN_STARTED,time));
            let notice=text(root,"promptSource")==Some("system")||root.get("origin").and_then(|value|text(value,"kind"))==Some("task-notification");
            if notice{self.notified(&body);}
            let input=if notice {None} else {Self::input(root,&body)};
            let mut record=item(format!("{}-{id}",if notice {"notice"} else {"user"}),if notice {ChatKind::NOTICE} else {ChatKind::USER},time);
            if notice {record.record.text=notice_text(&body);}
            else if let Some(input)=input {record.record.text=input;}
            else {(record.record.text,record.record.content)=super::attachments::project_with(&self.attachments,message.get("content"),&body,unpasted);}
            out.push(record);
        } else if kind==Some("assistant")&&text(message,"role")==Some("assistant") {
            self.configure(root,message,id);
            for (index,block) in blocks.iter().enumerate() {
                match text(block,"type") {
                    Some("text"|"thinking")=>{
                        let thinking=text(block,"type")==Some("thinking");
                        if let Some(body)=text(block,if thinking {"thinking"} else {"text"}).filter(|body|!body.is_empty()) {
                            let mut record=item(format!("claude-{id}-{index}"),if thinking {ChatKind::REASONING} else {ChatKind::ASSISTANT},time);
                            record.record.text=body.into();record.record.inline_reasoning=thinking;
                            if thinking {record.record.title="Thinking".into();}
                            // What stopped the response, which Claude Code writes as if the model had said it.
                            else if yes(root.get("isApiErrorMessage")) {record.record.kind=ChatKind::NOTICE;record.record.title=super::ERROR.into();}
                            out.push(record);
                        }
                    }
                    Some("tool_use")=>if let (Some(call),Some(name))=(text(block,"id"),text(block,"name")) {
                        if name=="Bash"&&let Some(input)=block.get("input"){
                            let field=|key|text(input,key).map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned);
                            // The native reader reparses page snapshots; repeated calls keep one cache entry.
                            self.bash.retain(|(id,..)|id!=call);
                            if self.bash.len()==64{self.bash.pop_front();}
                            self.bash.push_back((call.into(),field("description"),field("command"),time));
                        }
                        if matches!(name,"Agent"|"Task"){self.called(call,block.get("input"),time);}
                        if matches!(name,"TaskStop"|"KillShell"|"KillBash"){
                            let input=block.get("input");
                            let task=["task_id","shell_id","bash_id"].iter().find_map(|key|input.and_then(|i|text(i,key))).map(str::to_owned);
                            self.stops.retain(|(id,_)|id!=call);
                            if self.stops.len()==16{self.stops.pop_front();}
                            self.stops.push_back((call.into(),task));
                        }
                        let mut record=item(format!("tool-{call}"),ChatKind::TOOL,time);
                        record.record.title=name.into();
                        if let Some(input)=block.get("input") {
                            record.record.text=input.write_pretty(true);
                            let (tool,documents)=super::tool::project(name,input,text(root,"cwd"));
                            record.record.tool=Some(tool);
                            (record.record.documents,record.diffs)=documents.into_iter().unzip();
                        }
                        out.push(record);
                    },
                    _=>{},
                }
            }
            if ["end_turn","max_tokens","stop_sequence","refusal"].contains(&text(message,"stop_reason").unwrap_or(""))
                &&blocks.iter().any(|block|text(block,"type")==Some("text")) {
                self.value.busy=false;out.push(live_end());
            }
        }
        out
    }
}

pub(super) fn switched_model(output:&str)->Option<(String,Option<String>)> {
    let (name,tail)=output.strip_prefix("Set model to `")?.split_once('`')?;
    let name=name.split_once(" (").map_or(name,|(name,_)|name).trim();if name.is_empty() {return None}
    let model=model(name).unwrap_or_else(||name.into());
    let effort=tail.lines().next().and_then(|line|line.rsplit_once(" with `")).and_then(|(_,level)|level.strip_suffix("` effort"))
        .filter(|level|!level.is_empty()&&level.bytes().all(|byte|byte.is_ascii_lowercase()));
    Some((model,effort.map(str::to_owned)))
}
pub(super) fn switched_effort(output:&str)->Option<String> {
    let rest=output.strip_prefix("Set effort level to ")?;
    let (level,after)=rest.split_at(rest.find(|c:char|!c.is_ascii_lowercase()).unwrap_or(rest.len()));
    (!level.is_empty()&&(after.is_empty()||after.starts_with([' ',':','\n']))).then(||level.into())
}
fn model(name:&str)->Option<String> {
    let (family,tail)=name.split_once(' ')?;
    if family.is_empty()||!family.bytes().all(|byte|byte.is_ascii_alphabetic()) {return None}
    let end=tail.find(char::is_whitespace).unwrap_or(tail.len());let version=&tail[..end];
    if end<tail.len()&&!tail[end..].trim_start().starts_with('·') {return None}
    if version.is_empty()||!version.split('.').all(|part|!part.is_empty()&&part.bytes().all(|byte|byte.is_ascii_digit())) {return None}
    Some(format!("claude-{}-{}",family.to_ascii_lowercase(),version.replace('.',"-")))
}
fn notice_text(body:&str)->String {
    if !body.starts_with("<task-notification>") {return body.into()}
    let field=|name:&str|body.split_once(&format!("<{name}>"))?.1.split_once(&format!("</{name}>"))
        .map(|(body,_)|body.trim()).filter(|body|!body.is_empty());
    field("summary").map(str::to_owned).or_else(||field("status").map(|status|format!("Background task {status}")))
        .unwrap_or_else(||"Background task finished".into()).replace("&lt;","<").replace("&gt;",">")
        .replace("&quot;","\"").replace("&#39;","'").replace("&amp;","&")
}

// Native model navigation ported from the upstream Claude screen walker.
pub(crate) mod menu {
use super::super::codex::native::menu::{Input,Menu,Step,Answer};
use messages::api::{ChatChoice as Choice,ChatQuestion as Question,ChatInteraction as Interaction,ChatMode as Mode};
use term::Key;
type Error=std::io::Error;
fn error(code:&str,message:&str)->Error {Error::other(format!("{code}: {message}"))}
#[derive(Clone,PartialEq)]
pub enum Goal {Models,Efforts{model:String},Select{model:String,effort:Option<String>},Send{text:String,mode:Mode,command:bool},Stop}
pub struct Screen {pub text:String,pub cursor:(u16,u16),pub faint_tail:bool}
const PROMPTS: [&str; 3] = ["Select model", "Switch model?", "Change effort level?"];
pub fn lines(s: &str) -> Option<impl DoubleEndedIterator<Item = &str> + Clone> {
    (s.len() <= 65_536).then(|| s.lines().map(str::trim))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub number: u64,
    pub name: String,
    pub detail: String,
    pub current: bool,
    pub default: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub choices: Vec<Row>,
    pub selected: String,
    pub effort: Option<String>,
    pub count: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub choices: Vec<Row>,
    pub selected: String,
    pub detail: String,
}

/// 1-3 digits, like the old patterns' `\d{1,3}`.
fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())?
}
/// Upstream ClaudeModelMenu row: `^(?:(❯)|[↑↓])?\s*(\d{1,3})\.\s+(.+)$`, label before the first
/// gap of 2+ spaces.
fn row(s: &str) -> Option<Row> {
    let (n, tail) = s
        .strip_prefix(['❯', '↑', '↓'])
        .unwrap_or(s)
        .trim_start()
        .split_once('.')?;
    let tail = tail.strip_prefix(char::is_whitespace)?.trim_start();
    if tail.is_empty() {
        return None;
    }
    let (name, detail) = tail.split_once("  ").unwrap_or((tail, ""));
    let plain = name.replace('✔', "").replace(" (recommended)", "");
    Some(Row {
        number: number(n)?,
        name: plain.trim().into(),
        detail: detail.trim().into(),
        current: name.contains('✔'),
        default: name.contains("(recommended)"),
    })
}
/// Upstream `(?:^|\s)([a-zA-Z][a-zA-Z0-9-]*) effort\b`, first match.
fn effort(s: &str) -> Option<String> {
    s.match_indices(" effort").find_map(|(at, word)| {
        let level = s[..at].rsplit(char::is_whitespace).next()?;
        (level.starts_with(|c: char| c.is_ascii_alphabetic())
            && level.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !s[at + word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        .then(|| level.to_ascii_lowercase())
    })
}
pub fn read(s: &str) -> Option<View> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().rposition(|s| *s == PROMPTS[0])?;
    let end = all
        .iter()
        // Claude 2.1.352 lowercases its hints ("↑/↓ to navigate · s to use this session only · enter to save · esc to cancel").
        .rposition(|s| { let s = s.to_lowercase(); s.contains("s to use this session only") && s.contains("esc to cancel") })?;
    if end <= start
        || all[end + 1..]
            .iter()
            .any(|s| !s.chars().all(|c| matches!(c, '─' | '▔')))
    {
        return None;
    }
    let body = &all[start + 1..end];
    let (mut choices, mut selected, mut effort_, mut hidden) = (Vec::new(), None, None, None);
    for s in body {
        if let Some(row) = row(s) {
            if row.name.is_empty() || row.name.chars().count() >= 150 {
                return None;
            }
            if s.starts_with('❯') {
                selected = Some(row.name.clone());
            }
            choices.push(row);
        } else if let Some(level) = effort(s) {
            effort_ = Some(level);
        } else if let Some(n) = s
            .strip_prefix("… +")
            .and_then(|s| {
                s.strip_suffix(" models")
                    .or_else(|| s.strip_suffix(" model"))
            })
            .and_then(number)
        {
            hidden = Some(n);
        }
    }
    let total = choices.len() as u64 + hidden.unwrap_or(0);
    let count = ((hidden.is_some() || !body.iter().any(|s| s.starts_with(['↑', '↓'])))
        && total <= 100
        && choices
            .iter()
            .all(|r| (1..=total.max(1)).contains(&r.number)))
    .then_some(total);
    let unique = |key: fn(&Row) -> String| {
        choices
            .iter()
            .map(key)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            == choices.len()
    };
    if choices.is_empty()
        || choices.len() > 100
        || !unique(|r| r.name.clone())
        || !unique(|r| r.number.to_string())
        || choices.iter().filter(|r| r.current).count() > 1
        || count == Some(choices.len() as u64) && !choices.iter().any(|r| r.current)
    {
        return None;
    }
    Some(View {
        choices,
        selected: selected?,
        effort: effort_,
        count,
    })
}
impl View {
    pub fn catalog(&self) -> Menu {
        Menu {
            fast: None,
            default: self.choices.iter().find(|row| row.default).map(|row| row.name.clone()),
            result: None,
            choices: self
                .choices
                .iter()
                .map(|r| Choice {
                    id: r.name.clone(),
                    label: r.name.clone(),
                    detail: (!r.detail.is_empty()).then(|| r.detail.clone()),
                })
                .collect(),
            current: self
                .choices
                .iter()
                .find(|r| r.current)
                .map(|r| r.name.clone()),
        }
    }
}
pub fn model(s: &str) -> Option<String> {
    let (family, tail) = s.split_once(' ')?;
    if family.is_empty() || !family.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
    let v = &tail[..end];
    if end < tail.len() && !tail[end..].trim_start().starts_with('·') {
        return None;
    }
    if v.is_empty()
        || !v
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(format!(
        "claude-{}-{}",
        family.to_ascii_lowercase(),
        v.replace('.', "-")
    ))
}
/// What a fresh session's screen says of its configuration: no transcript line names a model before the first reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup {
    pub model: String,
    pub effort: Option<String>,
}
/// A session nothing was typed into yet: its banner's second row ('Opus 5.5 with high effort · Claude Max',
/// 'Sonnet 5.5 (1M context) · API Usage Billing') names the model, and the effort when it is not the model's default;
/// the live footer under the prompt ('● high · /effort') wins over the banner's effort. Only while the banner is the
/// conversation: a prompt row between it and the composer means messages were sent, and a `/model` since is in the
/// transcript. A banner naming its model in other words ('dispatch-fixture') is not read at all, its effort
/// neither (0.1.9 menu.rs startup, which read that effort alone).
pub fn startup(s: &str) -> Option<Startup> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().position(|s| {
        s.trim_start_matches(|c: char| !c.is_ascii_alphabetic())
            .strip_prefix("Claude Code v")
            .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    })?;
    let prompt = all.iter().rposition(|s| s.starts_with('❯'))?;
    if prompt <= start + 2
        || border(all[prompt - 1]).is_none()
        || all[start + 2..prompt - 1]
            .iter()
            .any(|s| s.starts_with('❯'))
    {
        return None;
    }
    let banner = (|| {
        let line = all[start + 1].trim_start_matches(|c: char| !c.is_ascii_alphabetic());
        let family = line.find(|c: char| !c.is_ascii_alphabetic())?;
        let rest = line[family..].strip_prefix(' ')?;
        let version = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let model = model(&format!("{} {}", &line[..family], &rest[..version]))?;
        let mut tail = &rest[version..];
        if let Some(close) = tail.strip_prefix(" (").and_then(|t| t.find(')')) {
            tail = &tail[close + 3..];
        }
        let mut level = None;
        if let Some((value, rest)) = tail
            .strip_prefix(" with ")
            .and_then(|t| t.split_once(" effort"))
            .filter(|(v, _)| !v.is_empty() && v.bytes().all(|b| b.is_ascii_lowercase()))
        {
            level = Some(value.to_owned());
            tail = rest;
        }
        tail.starts_with(" · ").then_some((model, level))
    })();
    let live = all[prompt + 1..].iter().rev().find_map(|s| {
        let (mark, level) = s.strip_suffix(" · /effort")?.rsplit_once(' ')?;
        (!level.is_empty()
            && level.bytes().all(|b| b.is_ascii_lowercase())
            && mark.rsplit(char::is_whitespace).next()?.chars().count() == 1)
            .then(|| level.to_owned())
    });
    let (model, level) = banner?;
    Some(Startup { model, effort: live.or(level) })
}
/// The menu row a goal's model names: the row of that name, else the one row naming that model
/// id ("Fable 5.1" for claude-fable-5-1), else the one non-default row describing it
/// ("Opus 5.5 · …"), as the app's `AgentModelMenu.row(for:in:)` reads them. An app remembers
/// the id a conversation reported when no row it had read named it.
fn listed<'a>(rows: &'a [Row], target: &str) -> Option<&'a Row> {
    if let Some(row) = rows.iter().find(|r| r.name == target) {
        return Some(row);
    }
    let id = |s: &str| model(s).is_some_and(|m| m == target);
    let named: Vec<_> = rows.iter().filter(|r| id(&r.name)).collect();
    if let [row] = named[..] {
        return Some(row);
    }
    let described: Vec<_> = rows.iter().filter(|r| !r.default && id(&r.detail)).collect();
    match (named.is_empty(), &described[..]) {
        (true, [row]) => Some(row),
        _ => None,
    }
}
/// The command whose report Chat reads from Claude's screen (`Usage`, 0.1.9 a20847a97).
pub const USAGE: &str = "/usage";
/// A usage bar's glyphs (Claude Code 2.1.321 draws `██████▌   13% used`).
const BAR: [char; 11] = ['█', '▉', '▊', '▋', '▌', '▍', '▎', '▏', '░', '▒', '▓'];
/// A row of key hints ('f to fix 1 of 4 · d to day · w to week'): keys for the terminal, not the report.
fn hints(line: &str) -> bool {
    line.split('·').all(|part| {
        part.trim().split_once(" to ").is_some_and(|(key, action)| {
            !key.is_empty() && key.chars().count() <= 7 && !key.contains(' ') && !action.trim().is_empty()
        })
    })
}
/// Claude's settings panel on any tab (`Settings  Status   Config   Usage   Stats` over the tab's rows, 'Esc to …'
/// under them): the report its rows make, its bars down to their percentages, its white space collapsed, without
/// key hints; and whether a row still says it is loading.
pub fn usage(s: &str) -> Option<(String, bool)> {
    let all: Vec<&str> = lines(s)?.collect();
    let tabs = all.iter().rposition(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.first() == Some(&"Settings") && ["Status", "Config", "Usage"].iter().all(|tab| words.contains(tab))
    })?;
    let footer = all.iter().rposition(|line| !line.is_empty())?;
    // "Esc to close", or lowercased from Claude 2.1.352 ("←/→ to switch · esc to close").
    let esc = |hint: &str| hint.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("Esc to "));
    let closes = |line: &str| esc(line) || hints(line) && line.split('·').any(|hint| esc(hint.trim()));
    if footer <= tabs || !closes(all[footer]) {
        return None;
    }
    let mut report: Vec<String> = Vec::new();
    let mut loading = false;
    for line in &all[tabs + 1..footer] {
        loading |= line.starts_with("Loading");
        if !line.is_empty() && hints(line) {
            continue;
        }
        let text = line.replace(BAR, " ").split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() || report.last().is_some_and(|last| !last.is_empty()) {
            report.push(text);
        }
    }
    while report.last().is_some_and(String::is_empty) {
        report.pop();
    }
    (!report.is_empty()).then(|| (report.join("\n"), loading))
}
/// Settled screens a typed `/usage` waits for its panel before it counts as a command like any other.
const OPENING: u8 = 2;
/// Settled screens a loading report waits before it is read as it stands.
const LOADING: u8 = 5;
/// `/usage` (Claude Code 2.1.321 opens its settings panel on the Usage tab, writes nothing to the transcript and
/// leaves nothing once closed): after the walk typed it and Enter, the panel's report is read once the screen
/// settled and nothing loads, Escape closes the panel, and the report is the command's result once the composer is
/// back. Only Escape is typed: the panel's letters act ('f to fix'). A panel that never opens leaves the command
/// as one typed.
#[derive(Default)]
pub struct Usage {
    report: Option<String>,
    waited: u8,
    escaped: u8,
}
impl Usage {
    pub fn step(&mut self, name: Option<&str>, screen: &Screen, settled: bool) -> Step {
        let escape = || Step::Keys(vec![Input::Key(Key::Escape)]);
        if let Some(report) = &self.report {
            let panel = usage(&screen.text).is_some();
            // Closed (the composer is back, or the settled screen shows no panel), or Escape no longer closes it.
            if !panel && (settled || ready(screen, true, name)) || settled && self.escaped >= 3 {
                return Step::Done(Menu { result: Some(("Usage".into(), report.clone())), ..Menu::default() });
            }
            if !settled {
                return Step::Wait;
            }
            self.escaped += 1;
            return escape();
        }
        match usage(&screen.text) {
            _ if !settled => Step::Wait,
            Some((_, true)) if self.waited < LOADING => {
                self.waited += 1;
                Step::Wait
            }
            Some((report, _)) => {
                self.report = Some(report);
                self.escaped = 1;
                escape()
            }
            None if self.waited < OPENING => {
                self.waited += 1;
                Step::Wait
            }
            None => Step::Done(Menu::default()),
        }
    }
}
pub fn confirmation(s: &str) -> Option<Confirmation> {
    let all: Vec<_> = lines(s)?.collect();
    let start = all.iter().rposition(|s| PROMPTS[1..].contains(s))?;
    let body = &all[start + 1..];
    if !body.iter().any(|s| {
        [
            "Your next response will be slower and use more tokens",
            "A PreModelSwitch hook asked you to confirm",
        ]
        .contains(s)
    }) {
        return None;
    }
    // Exactly two choice rows, one selected; Claude 2.1.331 adds one optional footer.
    let mut tail = all.iter().rev().filter(|s| !s.is_empty());
    let last = tail.next();
    let last = if last.is_some_and(|s| s.eq_ignore_ascii_case("Enter to confirm · Esc to cancel")) { tail.next() } else { last };
    let rows: Vec<_> = body
        .iter()
        .filter(|s| ["❯ ", "1. ", "2. "].iter().any(|p| s.starts_with(p)))
        .collect();
    let names: Vec<_> = rows.iter().map(|s| s.replace("❯ ", "")).collect();
    if rows.len() != 2
        || !names[0].starts_with("1. Yes, switch to ")
        || names[1] != "2. No, go back"
        || last != Some(rows[1])
        || rows.iter().filter(|s| s.starts_with("❯ ")).count() != 1
    {
        return None;
    }
    let choices: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(index, name)| Row {
            number: index as u64 + 1,
            name: name[3..].into(),
            detail: String::new(),
            current: false,
            default: false,
        })
        .collect();
    let selected = choices[usize::from(!rows[0].starts_with("❯ "))]
        .name
        .clone();
    let detail = body
        .iter()
        .take_while(|s| *s != rows[0])
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(Confirmation {
        title: all[start].into(),
        choices,
        selected,
        detail,
    })
}
/// Claude's native permission panel: a full rule opens it; the "...?" question sits above the
/// numbered options (one marked "❯ ") and the footer "Esc to cancel ...". Detail: the panel's
/// lines above the question (tool kind, description, the command box without its frame).
pub fn ready(screen: &Screen, working: bool, name: Option<&str>) -> bool {
    let Some(mut all) = lines(&screen.text).map(Iterator::collect::<Vec<_>>) else {
        return false;
    };
    if faint_only(screen) {
        if let Some(row) = all.get_mut(screen.cursor.1 as usize) {
            *row = "❯";
        }
    }
    let Some(prompt) = all.iter().rposition(|s| s.starts_with('❯')) else {
        return false;
    };
    if prompt == 0 || all[prompt] != "❯" || !all.get(prompt + 1).is_some_and(|s| rule(s)) {
        return false;
    }
    let Some(label) = border(all[prompt - 1]) else {
        return false;
    };
    if !label.is_empty() && name != Some(label) {
        return false;
    }
    footer(&all[prompt + 2..], working)
}
/// The cursor sits right after the prompt marker with faint text behind it: a placeholder or a
/// suggestion, nothing typed (0.1.9 10df29d1e).
fn faint_only(screen: &Screen) -> bool {
    screen.faint_tail
        && screen.text.lines().nth(screen.cursor.1 as usize).is_some_and(|s| {
            s.chars().take(screen.cursor.0 as usize).collect::<String>().trim() == "❯"
        })
}
/// What Claude's composer holds, its wrapped rows joined, white space collapsed (0.1.9 menu.rs drafted).
pub fn drafted(screen: &Screen, working: bool, name: Option<&str>) -> Option<String> {
    let all: Vec<&str> = lines(&screen.text)?.collect();
    let prompt = all.iter().rposition(|s| s.starts_with('❯'))?;
    let end = prompt + all[prompt..].iter().position(|s| rule(s))?;
    let label = border(all[prompt.checked_sub(1)?])?;
    if (!label.is_empty() && name != Some(label)) || !footer(&all[end + 1..], working) {
        return None;
    }
    let content = all[prompt..end].join(" ");
    let content = content.strip_prefix('❯').unwrap_or(&content);
    Some(content.split_whitespace().collect::<Vec<_>>().join(" "))
}
/// The rows under the composer: no other rule, and Claude's footer.
fn footer(below: &[&str], working: bool) -> bool {
    !below.iter().any(|s| rule(s))
        && below.iter().any(|s| {
            if s.contains("esc to interrupt") {
                return working;
            }
            mode(s)
                || s.contains("for shortcuts")
                || s.contains("for agents")
                || *s == "paste again to expand"
                || s.match_indices("← ").any(|(start, _)| {
                    let rest = &s[start + "← ".len()..];
                    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                    digits > 0
                        && rest[digits..].strip_prefix(" agent").is_some_and(|tail| {
                            let tail = tail.strip_prefix('s').unwrap_or(tail);
                            tail.is_empty() || tail.starts_with(char::is_whitespace)
                        })
                })
        })
}
/// Claude 2.1.293's permission-mode footer ('⏵⏵ auto mode on (shift+tab to cycle) · …',
/// '⏸ manual mode on · …'). At 80 columns or fewer it truncates before '← for agents' and
/// before 'esc to interrupt', so it shows the composer but not whether a turn is running.
fn mode(s: &str) -> bool {
    s.strip_prefix("⏵⏵ ")
        .or_else(|| s.strip_prefix("⏸ "))
        .and_then(|rest| rest.split([' ', '·', '(']).take_while(|word| !word.is_empty()).last())
        == Some("on")
}
// Empty for a plain rule, otherwise the literal session name within the rule.
fn border(s: &str) -> Option<&str> {
    if !s.starts_with('─') || !s.ends_with('─') {
        return None;
    }
    let label = s.trim_matches('─');
    if label.is_empty() {
        return Some(label);
    }
    label
        .strip_prefix(' ')?
        .strip_suffix(' ')
        .filter(|s| !s.contains('─'))
}
fn rule(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c == '─')
}

pub fn input(status: &str, name: Option<&str>, screen: &Screen, mode: Mode) -> bool {
    let steering = mode == Mode::STEER;
    ready(screen, steering, name)
        && (status == "idle" || steering && ["working", "busy"].contains(&status))
}

/// A narrow footer drops 'esc to interrupt'; a busy status with the composer up still interrupts.
pub fn interrupt(status: &str, name: Option<&str>, screen: &Screen) -> bool {
    !["idle", "waiting", "unknown"].contains(&status)
        && (["working", "busy"].contains(&status) && ready(screen, true, name)
            || lines(&screen.text).is_some_and(|lines| {
            lines
                .filter(|line| !line.is_empty())
                .rev()
                .take(4)
                .any(|line| line.to_lowercase().contains("esc to interrupt"))
            }))
}

#[derive(Default, PartialEq)]
enum Stage {
    #[default]
    Start,
    Models,
    Target,
    Efforts,
    Restore,
    Apply,
    Ask,
    Enter,
    Verify,
    Exit,
}
#[derive(Default)]
pub struct Walk {
    /// The last semantic keys this walk sent.
    pub inputs: Vec<Input>,
    /// Core's flag for the next screen: the 1 s settle sample (a clamped end) versus a change
    /// or a 40 ms sample. None (direct callers) falls back to "same text as the last screen".
    pub settled: Option<bool>,
    goal: Option<Goal>,
    stage: Stage,
    rows: Vec<Row>,
    ring: Vec<String>,
    visited: Vec<String>,
    direction: usize,
    original: Option<String>,
    active: Option<String>,
    scope: Option<Confirmation>,
    decision: usize,
    pub(crate) cancelled: bool,
    opening: bool,
    previous: Option<View>,
    /// The settled menu when the last arrow key was sent, until its result settles.
    before: Option<View>,
    /// The previous delivered screen text: core re-delivers it unchanged at the settle deadline.
    raw: Option<String>,
    /// A read catalog or effort list, returned once Escape has closed the menu (Stage::Exit).
    result: Option<Menu>,
    /// A refused menu walk returns its failure only after Escape has closed it.
    failure: Option<Error>,
    /// A typed `/usage` whose panel is being read, from its Enter until its result.
    usage: Option<Usage>,
}
impl Walk {
    /// The panel of a typed /usage belongs to Chat, not a dialog waiting for the user (019 live.rs:40).
    pub fn reading_usage(&self)->bool{self.usage.is_some()}

    fn keys(&mut self, index: usize) -> Vec<Input> {
        self.inputs = vec![match index {
            0 => Input::Key(Key::Up),
            1 => Input::Key(Key::Down),
            2 => Input::Key(Key::Left),
            3 => Input::Key(Key::Right),
            4 => Input::Key(Key::Enter),
            5 => Input::Key(Key::Escape),
            _ => Input::Raw(b"s".to_vec()),
        }];
        self.inputs.clone()
    }
    fn key(&mut self, index: usize) -> Step {
        if index < 4 {
            self.before = self.previous.clone();
        }
        Step::Keys(self.keys(index))
    }
    fn abandon(&mut self, failure: Error) -> Step {
        self.failure = Some(failure);
        self.stage = Stage::Exit;
        self.key(5)
    }
    fn open(&mut self) -> Step {
        self.inputs = vec![Input::Paste("/model".into()), Input::Key(Key::Enter)];
        Step::Keys(self.inputs.clone())
    }
    pub fn answer(&mut self, answers: Vec<(String, Answer)>) -> Result<Vec<Input>, Error> {
        self.inputs.clear();
        let scope = self
            .scope
            .as_ref()
            .filter(|_| self.stage == Stage::Ask)
            .ok_or_else(|| error("expired", "Claude's confirmation changed"))?;
        if answers.len() != 1 || answers[0].0 != "confirmation" {
            return Err(error("invalid", "Choose one confirmation answer"));
        }
        let decision = match &answers[0].1 {
            Answer::Options(v) if v.len() == 1 && v[0] < 2 => v[0],
            _ => return Err(error("invalid", "Choose Yes or No")),
        };
        let choice = scope
            .choices
            .get(decision)
            .ok_or_else(|| error("changed", "Claude's confirmation changed"))?;
        let selected = choice.name == scope.selected;
        self.decision = decision;
        self.cancelled = decision == 1;
        self.stage = if selected {
            Stage::Verify
        } else {
            Stage::Enter
        };
        Ok(self.keys(if selected {
            4
        } else {
            self.decision
        }))
    }
    pub fn next(
        &mut self,
        session: &str,
        status: &str,
        name: Option<&str>,
        goal: &Goal,
        screen: &Screen,
    ) -> Step {
        self.inputs.clear();
        if self.goal.as_ref() != Some(goal) {
            self.goal = Some(goal.clone());
            self.stage = Stage::Start;
            self.visited.clear();
            self.direction = 0;
            self.cancelled = false;
            self.scope = None;
            self.opening = false;
            self.previous = None;
            self.before = None;
            self.result = None;
            self.failure = None;
            self.usage = None;
        }
        let repeated = self
            .settled
            .take()
            .unwrap_or(self.raw.as_deref() == Some(screen.text.as_str()));
        self.raw = Some(screen.text.clone());
        if matches!(goal,Goal::Send{..}|Goal::Stop) {
            // `/usage` is typed as any command; once its Enter is typed, its panel is read (`Usage`).
            if let Some(reading)=&mut self.usage {
                let step=reading.step(name,screen,repeated);
                if matches!(step,Step::Done(_)|Step::Fail(_)) {self.usage=None;self.goal=None;}
                return step;
            }
            if self.stage==Stage::Exit {self.goal=None;return Step::Done(Menu::default())}
            if self.stage==Stage::Enter {
                self.stage=Stage::Exit;
                if matches!(goal,Goal::Send{text,command:true,..} if text.trim()==USAGE) {self.usage=Some(Usage::default());return Step::Keys(self.keys(4))}
                return Step::Submit(self.keys(4));
            }
            let valid=!matches!(goal,Goal::Send{text,..} if text.bytes().any(|byte|byte<32&&byte!=b'\n'&&byte!=b'\t'));
            let redraw=!repeated&&lines(&screen.text).is_some_and(|all| {
                let all=all.collect::<Vec<_>>();let bottom=all.iter().rposition(|line|rule(line)).unwrap_or(0);
                let top=all[..bottom].iter().rposition(|line|border(line).is_some()).map_or(0,|row|row+1);
                !all[top..bottom].iter().any(|line|line.starts_with('❯'))||!(top..bottom).contains(&(screen.cursor.1 as usize))
            });
            // The session could take this send; only the text in its prompt is in the way (0.1.9 10df29d1e).
            let held=match goal {
                Goal::Send{mode,..} if valid&&!faint_only(screen)&&(status=="idle"||*mode==Mode::STEER&&["working","busy"].contains(&status))=>
                    drafted(screen,*mode==Mode::STEER,name).filter(|text|!text.is_empty()),
                _=>None,
            };
            if let (Some(shown),Goal::Send{text,command,..})=(&held,goal) {
                // The screen can still show the message just sent: text there is believed once it has stayed.
                if !repeated {return Step::Wait}
                // It is this very message, pasted and never submitted (its helper ended before the Return): only the
                // Return is missing, and pasting it again would send it twice over.
                if !command&&!shown.is_empty()&&*shown==text.split_whitespace().collect::<Vec<_>>().join(" ") {
                    self.stage=Stage::Exit;return Step::Submit(self.keys(4));
                }
            }
            return match goal {
                Goal::Stop if interrupt(status,name,screen)=>{self.stage=Stage::Exit;Step::Submit(self.keys(5))},
                // The turn ended before this Stop, or an earlier one ended it: nothing to stop. A footer that still
                // says a turn runs is ahead of the status, which follows.
                Goal::Stop if status=="idle"=>if ready(screen,true,name)&&!ready(screen,false,name){Step::Wait}else{Step::Done(Menu::default())},
                Goal::Send{text,mode,..} if valid&&input(status,name,screen,*mode)=>{
                    // The caller fenced a prompt (`backend::fence`) before its attachment path lines; it is pasted as it is.
                    self.inputs=vec![Input::Paste(text.clone())];
                    self.stage=Stage::Enter;Step::Keys(self.inputs.clone())
                },
                Goal::Send{mode:Mode::PROMPT,..} if valid&&status=="idle"&&(redraw||ready(screen,true,name)&&!ready(screen,false,name))=>Step::Wait,
                // A queued prompt sent on the app's lagging state finds Claude still busy with the one before: it
                // waits for that turn's end; Claude's own draft still refuses it.
                Goal::Send{mode:Mode::PROMPT,..} if valid&&["working","busy"].contains(&status)&&(faint_only(screen)||drafted(screen,false,name).is_none_or(|text|text.is_empty()))=>Step::Wait,
                _=>Step::Fail(held.map_or_else(
                    ||error("input","Claude's current prompt or session does not allow input"),
                    |text|Error::other(crate::parts::chat::backend::terminal_draft("Claude",&text)),
                )),
            }
        }
        match self.stage {
            Stage::Ask => return Step::Wait,
            Stage::Enter => {
                let now = confirmation(&screen.text);
                let same = |now: &Confirmation, old: &Confirmation| {
                    now.title == old.title && now.choices == old.choices
                };
                // Claude redraws the highlight after the arrow, later than core's 40 ms samples:
                // the unchanged confirmation counts as changed only once the screen settled.
                if !repeated
                    && now.as_ref().zip(self.scope.as_ref()).is_some_and(|(now, old)| {
                        same(now, old) && now.selected == old.selected
                    })
                {
                    return Step::Wait;
                }
                if !now.is_some_and(|now| {
                    self.scope.as_ref().is_some_and(|old| {
                        old.choices
                            .get(self.decision)
                            .is_some_and(|choice| same(&now, old) && now.selected == choice.name)
                    })
                }) {
                    return Step::Fail(error(
                        "changed",
                        "Claude's confirmation changed; open Terminal",
                    ));
                }
                self.stage = Stage::Verify;
                return self.key(4);
            }
            Stage::Apply => {
                if let Some(scope) = confirmation(&screen.text) {
                    let q = Question {
                        content: Vec::new(),
                        id: "confirmation".into(),
                        header: scope.title.clone(),
                        text: scope.detail.clone(),
                        secret: false,
                        multiple: false,
                        custom: false,
                        options: scope
                            .choices
                            .iter()
                            .map(|r| Choice {
                                id: r.number.to_string(),
                                label: r.name.clone(),
                                detail: None,
                            })
                            .collect(),
                    };
                    self.scope = Some(scope);
                    self.stage = Stage::Ask;
                    return Step::Ask(Interaction {
                        key: None,
                        turn: None,
                        record: None,
                        id: format!("menu:{session}"),
                        approval: false,
                        blocking: true,
                        questions: vec![q],
                    });
                }
                if ready(screen, false, name) {
                    self.stage = Stage::Verify;
                    self.opening = true;
                    return self.open();
                }
                return Step::Wait;
            }
            Stage::Exit => {
                if read(&screen.text).is_some()
                    || confirmation(&screen.text).is_some()
                    || !ready(screen, false, name)
                {
                    return Step::Wait;
                }
                self.goal = None;
                if let Some(failure) = self.failure.take() { return Step::Fail(failure); }
                return Step::Done(self.result.take().unwrap_or_else(|| Menu {
                    fast: None,
                    default: None,
                    result: None,
                    choices: Vec::new(),
                    current: self.active.clone(),
                }));
            }
            _ => {}
        }
        let Some(view) = read(&screen.text) else {
            self.previous = None;
            return if matches!(self.stage, Stage::Start | Stage::Verify)
                && !self.opening
                && ready(screen, false, name)
            {
                self.opening = true;
                self.open()
            } else {
                Step::Wait
            };
        };
        // Upstream ChatModelPicker.swift:474-499: a menu counts once two samples agree; after an
        // arrow key it must also differ from the menu before the key, unless the unchanged
        // screen comes back at the settle deadline (a clamped end).
        let settled = self.previous.as_ref() == Some(&view)
            && self
                .before
                .as_ref()
                .is_none_or(|before| *before != view || repeated);
        if (matches!(self.stage, Stage::Start | Stage::Verify) || self.before.is_some()) && !settled
        {
            self.previous = Some(view);
            return Step::Wait;
        }
        self.before = None;
        self.opening = false;
        if self.stage == Stage::Start {
            self.active = view
                .choices
                .iter()
                .find(|r| r.current)
                .map(|r| r.name.clone());
            self.stage = if *goal == Goal::Models {
                self.rows.clear();
                Stage::Models
            } else {
                Stage::Target
            };
        }
        for row in &view.choices {
            if !self.rows.iter().any(|r| r.name == row.name) {
                self.rows.push(row.clone())
            }
        }
        // One bounded two-direction walk for clamped/wrapping models and effort.
        if matches!(self.stage, Stage::Models | Stage::Efforts) {
            let models = self.stage == Stage::Models;
            let value = if models {
                Some(view.selected.clone())
            } else {
                view.effort.clone()
            };
            if let Some(value) = value {
                if !models && !self.ring.contains(&value) {
                    if self.direction == 0 {
                        self.ring.insert(0, value.clone())
                    } else {
                        self.ring.push(value.clone())
                    }
                }
                let full = models
                    && view.count.is_some_and(|n| {
                        self.rows.len() == n as usize
                            && (1..=n).all(|i| self.rows.iter().any(|r| r.number == i))
                    });
                if full {
                    self.stage = Stage::Restore
                } else if self.visited.contains(&value)
                    || self.visited.len() == if models { 100 } else { 16 }
                {
                    // Upstream loadClaudeChoices: a value revisited after a real move closed a
                    // full wrap; only a clamped end (no move) turns the walk around. Efforts use
                    // the same rule (2.1.283's effort ring wraps; walking it back adds nothing).
                    let wrapped = self.visited.last() != Some(&value);
                    if self.direction == 0 && !wrapped {
                        self.direction = 1;
                        self.visited.clear()
                    } else {
                        self.stage = Stage::Restore
                    }
                }
                if self.stage != Stage::Restore {
                    self.visited.push(value);
                    return self.key(if models {
                        1 - self.direction
                    } else {
                        2 + self.direction
                    });
                }
            } else {
                self.stage = Stage::Restore
            }
        }
        let target = match goal {
            // Upstream ChatModelPicker.loadClaudeChoices leaves the highlight where the catalog
            // walk ended; only the effort walk restores (loadClaudeEfforts).
            Goal::Models => view.selected.clone(),
            Goal::Efforts { model } | Goal::Select { model, .. } => {
                listed(&self.rows, model).map_or_else(|| model.clone(), |row| row.name.clone())
            },
            Goal::Send{..}|Goal::Stop=>unreachable!(),
        };
        let target = target.as_str();
        if view.selected != target {
            let Some(row) = self.rows.iter().find(|r| r.name == target) else {
                return self.abandon(error("changed", "Choose a listed Claude model"));
            };
            let selected = view
                .choices
                .iter()
                .find(|r| r.name == view.selected)
                .unwrap();
            return self.key(usize::from(selected.number < row.number));
        }
        let current = self.active.as_deref() == Some(target);
        if self.stage == Stage::Target {
            self.original = view.effort.clone();
            self.visited.clear();
            self.direction = 0;
            if matches!(goal, Goal::Efforts { .. }) {
                self.ring.clear();
                self.stage = Stage::Efforts;
                return self.next(session, status, name, goal, screen);
            }
            self.stage = Stage::Restore;
        }
        let level = match goal {
            Goal::Select { effort, .. } => effort.as_ref(),
            Goal::Efforts { .. } => self.original.as_ref(),
            _ => None,
        };
        if self.stage != Stage::Verify && level != view.effort.as_ref() && level.is_some() {
            let target = level.and_then(|s| self.ring.iter().position(|r| r == s));
            let current = view
                .effort
                .as_ref()
                .and_then(|s| self.ring.iter().position(|r| r == s));
            let (Some(target), Some(current)) = (target, current) else {
                return self.abandon(error(
                    "changed",
                    "This Claude effort is no longer available",
                ));
            };
            return self.key(2 + usize::from(current < target));
        }
        // The chat picker has no close call, so a read leaves no menu in Terminal: Escape, and
        // Stage::Exit returns the result once the composer is back. Select reopens /model.
        match goal {
            Goal::Models => {
                self.rows.sort_by_key(|r| r.number);
                self.result = Some(
                    View {
                        choices: self.rows.clone(),
                        ..view
                    }
                    .catalog(),
                );
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Efforts { .. } => {
                const RANK: [&str; 9] = [
                    "ultracode",
                    "ultra",
                    "max",
                    "xhigh",
                    "high",
                    "medium",
                    "low",
                    "minimal",
                    "none",
                ];
                let mut values = self.ring.clone();
                values.sort_by_key(|s| RANK.iter().position(|r| r == s).unwrap_or(RANK.len()));
                let empty = values.is_empty();
                let choices = if empty {
                    vec![Choice {
                        id: "default".into(),
                        label: "Default".into(),
                        detail: Some("This model has no adjustable effort".into()),
                    }]
                } else {
                    values
                        .iter()
                        .map(|s| {
                            let mut chars = s.chars();
                            Choice {
                                id: s.clone(),
                                label: chars.next().unwrap().to_uppercase().collect::<String>()
                                    + chars.as_str(),
                                detail: None,
                            }
                        })
                        .collect()
                };
                self.result = Some(Menu {
                    fast: None,
                    default: empty.then(|| "default".into()),
                    result: None,
                    choices,
                    current: if empty {
                        Some("default".into())
                    } else if current {
                        self.original.clone()
                    } else {
                        None
                    },
                });
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Select { effort, .. } if self.stage == Stage::Verify => {
                if !self.cancelled
                    && (view.choices.iter().find(|r| r.current).map(|r| r.name.as_str()) != Some(target)
                        || &view.effort != effort)
                {
                    return Step::Fail(error(
                        "changed",
                        "Claude did not confirm the change; check Terminal before retrying",
                    ));
                }
                self.active = view
                    .choices
                    .iter()
                    .find(|r| r.current)
                    .map(|r| self::model(&r.detail).unwrap_or_else(|| r.name.clone()));
                self.stage = Stage::Exit;
                self.key(5)
            }
            Goal::Select { .. } => {
                self.stage = Stage::Apply;
                self.key(6)
            }
            Goal::Send { .. } | Goal::Stop => unreachable!(),
        }
    }
}

/// Test-only: a walk at Claude's confirmation, asked (`decision` None) or answered and entering it.
#[cfg(test)]
impl Walk {
    pub(crate) fn at(goal: Goal, scope: Option<Confirmation>, decision: Option<usize>) -> Walk {
        Walk { goal: Some(goal), scope, stage: if decision.is_some() { Stage::Enter } else { Stage::Ask }, decision: decision.unwrap_or(0), ..Walk::default() }
    }
}
}

#[cfg(test)]
#[path = "claude.menu.test.rs"]
mod menu_tests;

/// Owned Claude print forks use the same Chat values and physical delivery receipts as native chats.
#[path = "claude/side_environment.rs"]
mod side_environment;
pub(crate) mod sides {
    use super::{Json,text};
    use crate::{channel::{Channel,Event as Io},chat::{Binding,Event},tape::Tape,value};
    use messages::api::{self,Outcome};
    use std::{collections::{BTreeMap,VecDeque},io,process::Command};
    struct Spawn {channel:Channel,process:api::SshProcess}
    struct Sent {call:Option<u64>,partial:bool,form:Option<String>,open:bool}
    struct Side {
        tape:Tape,section:String,parent:Binding,binding:Option<Binding>,value:api::ChatValue,question:String,readonly:bool,session:String,
        worker:crate::parts::work::Worker<io::Result<Spawn>>,opening:bool,submitted:bool,required:Option<u64>,spawned:Option<Spawn>,channel:Option<Channel>,lines:super::super::json::Lines,
        call:Option<u64>,close:Vec<u64>,serial:u64,writes:BTreeMap<u64,Sent>,requests:BTreeMap<String,super::super::hooks::Request>,
        items:Vec<chat::Item>,closing:bool,ended:bool,until:Option<u64>,failure:Option<String>,
    }
    #[derive(Default)]
    pub(crate) struct Sides {forks:BTreeMap<u32,Side>,ready:Vec<Event>}
    fn denied(id:&str)->Vec<u8>{Json::Object(vec![("type".into(),Json::Text("control_response".into())),("response".into(),Json::Object(vec![
        ("subtype".into(),Json::Text("success".into())),("request_id".into(),Json::Text(id.into())),("response".into(),Json::Object(vec![("behavior".into(),Json::Text("deny".into())),("message".into(),Json::Text("Permission denied.".into()))]))]))]).write().into_bytes()}
    /// The fork's `--model` and `--effort`: the parent's, so the side answers as the main conversation would (0.1.9
    /// claude side.rs:382-394 `pinned`).
    pub(super) fn pinned(model:Option<&str>,effort:Option<&str>)->Vec<String>{
        const EFFORTS:[&str;5]=["low","medium","high","xhigh","max"];
        let mut arguments=model.map(|model|vec!["--model".to_owned(),model.to_owned()]).unwrap_or_default();
        if let Some(effort)=effort.map(str::to_ascii_lowercase).filter(|effort|EFFORTS.contains(&effort.as_str())){arguments.extend(["--effort".to_owned(),effort]);}
        arguments
    }
    #[cfg(test)]
    #[test]
    fn the_fork_runs_on_the_parents_model_and_effort() {
        let strings=|items:&[&str]|items.iter().map(|item|item.to_string()).collect::<Vec<_>>();
        assert_eq!(pinned(Some("claude-fable-5-2"),Some("xhigh")),strings(&["--model","claude-fable-5-2","--effort","xhigh"]));
        assert_eq!(pinned(Some("claude-fable-5-2"),Some("High")),strings(&["--model","claude-fable-5-2","--effort","high"]));
        // No effort, or one the command line would refuse: Claude's own default, never a failed fork.
        assert_eq!(pinned(Some("claude-fable-5-2"),None),strings(&["--model","claude-fable-5-2"]));
        assert_eq!(pinned(Some("claude-fable-5-2"),Some("ultra")),strings(&["--model","claude-fable-5-2"]));
        assert_eq!(pinned(None,Some("low")),strings(&["--effort","low"]));
    }
    fn spawn(parent:&Binding,session:&str,readonly:bool,pinned:&[String],tape:&Tape,section:&str)->io::Result<Spawn>{
        let observed=crate::process::observed::Observed::new(tape.clone(),section.into());
        let uid=observed.uid()?;let before=observed.sample(parent.process.pid)?;
        if before.process!=parent.process||before.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
        let mut command=Command::new(&parent.process.executable);command.current_dir(&parent.directory).args([
            "--print","--verbose","--input-format","stream-json","--output-format","stream-json","--permission-prompt-tool","stdio",
            "--resume",parent.session.as_deref().ok_or(io::ErrorKind::InvalidInput)?,"--fork-session","--no-session-persistence","--append-system-prompt",
            "You are in a separate side conversation. The inherited thread is reference context only. Do not continue its task or goal. Answer only new messages in this side conversation. Do not interact with the main thread or its agents.","--session-id",session]);
        if readonly{command.args(["--tools","Read,Grep,Glob,AskUserQuestion","--strict-mcp-config","--mcp-config","{\"mcpServers\":{}}","--permission-mode","manual","--settings","{\"disableAllHooks\":true}"]);}
        command.args(pinned);
        let (process,directory)=(parent.process.clone(),parent.directory.clone());
        let channel=Channel::inherit_selected(command,parent.process.clone(),&super::side_environment::ENVIRONMENT,tape.clone(),format!("{section}/channel"),
            move |environment|super::side_environment::inherit(&process,&directory,environment))?;
        let child=observed.sample(channel.pid.ok_or(io::ErrorKind::InvalidData)?)?;
        if child.uid!=uid||child.process.executable!=parent.process.executable||observed.sample(parent.process.pid)?!=before{return Err(io::ErrorKind::PermissionDenied.into())}
        Ok(Spawn{channel,process:child.process})
    }
    impl Side {
        fn publish(&mut self,chat:u32,events:&mut Vec<Event>){
            self.value.interactions=self.requests.values().map(|request|request.interaction.clone()).collect();
            events.push(Event::Value{chat,value:self.value.clone()});
            events.push(Event::Records{chat,items:self.items.clone(),historical:false,earlier:false,reset:true});
        }
        fn write(&mut self,bytes:Vec<u8>,call:Option<u64>,form:Option<String>,open:bool)->io::Result<()> {
            if bytes.len()>4_194_304{return Err(io::ErrorKind::InvalidInput.into())}
            self.serial=self.serial.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?;
            let mut bytes=bytes;bytes.push(b'\n');self.channel.as_mut().ok_or(io::ErrorKind::NotConnected)?.send(self.serial,bytes)?;
            self.writes.insert(self.serial,Sent{call,partial:false,form,open});Ok(())
        }
        fn send(&mut self,question:&str,call:Option<u64>,open:bool)->io::Result<()> {
            let question=question.trim();if question.is_empty()||question.len()>1_048_576{return Err(io::ErrorKind::InvalidInput.into())}
            let bytes=Json::Object(vec![("type".into(),Json::Text("user".into())),("message".into(),Json::Object(vec![("role".into(),Json::Text("user".into())),("content".into(),Json::Text(question.into()))])),("session_id".into(),Json::Text(self.parent.session.clone().ok_or(io::ErrorKind::InvalidData)?)),("parent_tool_use_id".into(),Json::Null)]).write().into_bytes();
            self.write(bytes,call,None,open)?;self.value.busy=true;self.value.attention=None;Ok(())
        }
        /// A closing side's cleanup, one pass: its worker joined and its process reaped, it ends.
        fn wind(&mut self,chat:u32,events:&mut Vec<Event>)->io::Result<()> {
            if !self.closing||self.opening||!self.worker.finish()?{return Ok(())}
            let joined=if let Some(channel)=&mut self.channel{channel.begin_close()?;if channel.finished()?{channel.end()?;true}else{false}}else{true};
            if joined{self.end(chat,events);}Ok(())
        }
        /// It has ended: its calls are answered with the reason, and its value says it.
        fn end(&mut self,chat:u32,events:&mut Vec<Event>){
            self.ended=true;self.channel=None;let reason=self.failure.take().unwrap_or_else(||"Side closed.".into());
            if let Some(call)=self.call.take(){events.push(Event::Reply{call,outcome:Outcome::Error(reason.clone())});}
            for (_,sent) in std::mem::take(&mut self.writes){if let Some(call)=sent.call{events.push(Event::Reply{call,outcome:Outcome::Ok(api::ChatSent{written:false,uncertain:sent.partial,reason:Some(reason.clone())}.encoded())});}}
            for call in self.close.drain(..){events.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
            self.requests.clear();self.value.busy=false;self.value.process=None;self.value.owner.clear();self.value.attention=Some(reason);if self.binding.is_some(){self.publish(chat,events);}
        }
        fn stop(&mut self,reason:String)->io::Result<()> {
            self.closing=true;if !self.submitted{self.opening=false;}self.until=None;self.failure.get_or_insert(reason);self.worker.close()?;
            if let Some(channel)=&mut self.channel{channel.begin_close()?;}Ok(())
        }
        fn receive(&mut self,doc:Json)->io::Result<()> {
            match text(&doc,"type") {
                Some("control_request")=>{
                    let id=text(&doc,"request_id").ok_or(io::ErrorKind::InvalidData)?.to_owned();
                    let request=super::super::hooks::Request::new(doc.clone());
                    let request=match request{Ok(request)if !(self.readonly&&request.interaction.approval)=>request,_=>{self.write(denied(&id),None,None,false)?;return Ok(())}};
                    if self.requests.contains_key(&id){return Ok(())}
                    if request.interaction.approval&&self.requests.values().any(|r|r.interaction.approval){self.write(denied(&id),None,None,false)?;}
                    else {if !request.interaction.approval{self.requests.retain(|_,r|r.interaction.approval);}self.requests.insert(id,request);}
                }
                Some("control_cancel_request")=>{if let Some(id)=text(&doc,"request_id"){self.requests.remove(id);}}
                Some("assistant")=>{
                    if let Some(message)=doc.get("message") {
                        let body=super::content(message.get("content"));if body.is_empty(){return Ok(())}if body.len()>1_048_576{return Err(io::ErrorKind::InvalidData.into())}
                        let id=text(message,"id").ok_or(io::ErrorKind::InvalidData)?.to_owned();
                        let item=chat::Item{record:api::ChatRecord{id:id.clone(),kind:api::ChatKind::ASSISTANT,text:body,completed:true,..Default::default()},..Default::default()};
                        if let Some(old)=self.items.iter_mut().find(|item|item.record.id==id){*old=item}else{self.items.push(item);}
                    }
                }
                Some("result")=>{self.value.busy=false;self.requests.clear();if matches!(doc.get("is_error"),Some(Json::Bool(true))){self.value.attention=Some(doc.get("errors").and_then(Json::list).map(|errors|errors.iter().filter_map(Json::text).collect::<Vec<_>>().join("\n")).unwrap_or_else(||"The side question failed.".into()));}}
                _=>{},
            }Ok(())
        }
    }
    impl Sides {
        pub fn open(&mut self,call:u64,parent:Binding,chat:u32,mut state:api::ChatValue,question:String,readonly:bool,tape:Tape,required:u64,now:u64)->io::Result<()> {
            if question.trim().is_empty()||question.len()>1_048_576||parent.session.as_deref().is_none_or(|session|!super::uuid(session)){return Err(io::ErrorKind::InvalidInput.into())}
            let section=format!("chat/claude/{chat}/side");
            let bytes=tape.call(&section,"session",Vec::new(),||{use std::io::Read;let mut bytes=[0;16];std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;bytes[6]=bytes[6]&15|64;bytes[8]=bytes[8]&63|128;Ok(bytes.to_vec())})?;
            if bytes.len()!=16{return Err(io::ErrorKind::InvalidData.into())}
            let hex=bytes.iter().map(|byte|format!("{byte:02x}")).collect::<String>();let session=format!("{}-{}-{}-{}-{}",&hex[..8],&hex[8..12],&hex[12..16],&hex[16..20],&hex[20..]);
            let worker=crate::parts::work::Worker::new(1,1,tape.clone(),format!("{section}/opening"))?;

            state=api::ChatValue{harness:state.harness,key:state.key,model:state.model,model_label:state.model_label,version:state.version,conversation:Some(session.clone()),busy:true,..Default::default()};
            self.forks.insert(chat,Side{tape,section,parent,binding:None,value:state,question,readonly,session,worker,opening:true,submitted:false,required:Some(required),spawned:None,channel:None,lines:super::super::json::Lines::strict(4_194_304),call:Some(call),close:Vec::new(),serial:0,writes:BTreeMap::new(),requests:BTreeMap::new(),items:Vec::new(),closing:false,ended:false,until:Some(now.saturating_add(20_000)),failure:None});Ok(())
        }
        pub fn contains(&self,chat:u32)->bool{self.forks.contains_key(&chat)}
        pub fn parents(&self)->Vec<Binding>{self.forks.values().filter(|side|side.binding.is_none()&&!side.closing).map(|side|side.parent.clone()).collect()}
        pub fn refresh_needed(&self)->bool{self.forks.values().any(|side|side.spawned.is_some()&&!side.closing&&side.required.is_none())}
        pub fn refresh(&mut self,revision:u64){for side in self.forks.values_mut().filter(|side|side.spawned.is_some()&&!side.closing&&side.required.is_none()){side.required=Some(revision);}}
        pub fn deadline(&self)->Option<u64>{self.forks.values().filter_map(|side|side.until).min()}
        pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.forks.values().filter(|side|!side.ended).flat_map(|side|side.worker.descriptor().into_iter().chain(side.channel.as_ref().into_iter().flat_map(Channel::descriptors))).collect()}
        pub fn cancel(&mut self,call:u64)->io::Result<bool>{for side in self.forks.values_mut(){if side.call==Some(call){side.call=None;side.stop("Side opening was canceled.".into())?;return Ok(true)}}Ok(false)}
        /// Every side stops; one whose stop fails does not keep the others running (it ends at the next step).
        pub fn close(&mut self)->io::Result<()>{let mut failed=Ok(());for side in self.forks.values_mut().filter(|side|!side.ended&&!side.closing){if let Err(error)=side.stop("Side authority was withdrawn.".into()){failed=failed.and(Err(error));}}failed}
        pub fn call(&mut self,call:u64,command:&api::command::Chat,allowed:bool)->io::Result<bool> {
            use api::command::Chat as C;
            let chat=match command{C::Get(p)|C::Stop(p)|C::SideClose(p)=>p.chat,C::Send(p)=>p.chat,C::Answer(p)=>p.chat,C::Command(p)=>p.chat,C::Model(p)=>p.chat,C::Side(p)=>p.chat,_=>return Ok(false)};
            if !self.contains(chat){return Ok(false)}let side=self.forks.get_mut(&chat).expect("listed fork");if !allowed{return Err(io::ErrorKind::PermissionDenied.into())}
            if side.ended||side.closing||side.binding.is_none(){return Err(io::Error::other("unavailable: The side conversation is closed."))}
            let binding=side.binding.as_ref().ok_or(io::ErrorKind::NotConnected)?;
            let observed=crate::process::observed::Observed::new(side.tape.clone(),format!("{}/input",side.section));let sample=observed.sample(binding.process.pid)?;
            if sample.process!=binding.process||sample.uid!=observed.uid()?||observed.sample(binding.process.pid)?!=sample{return Err(io::ErrorKind::PermissionDenied.into())}
            match command{
                C::Get(_)=>{side.publish(chat,&mut self.ready);self.ready.push(Event::Reply{call,outcome:Outcome::Ok(Vec::new())});}
                C::Send(params)if params.attachments.is_empty()=>{side.send(&params.text,Some(call),false)?;}
                C::Answer(params)=>{if side.writes.values().any(|sent|sent.form.as_ref()==Some(&params.interaction)){return Err(io::ErrorKind::WouldBlock.into())}let request=side.requests.get(&params.interaction).ok_or(io::ErrorKind::NotFound)?;let bytes=request.answer(params.answers.clone()).map_err(io::Error::other)?;side.write(bytes,Some(call),Some(params.interaction.clone()),false)?;}
                C::SideClose(_)=>{side.close.push(call);side.stop("Side closed.".into())?;}
                _=>return Err(io::Error::new(io::ErrorKind::Unsupported,"This side operation is not supported.")),
            }Ok(true)
        }
        pub fn step(&mut self,valid:&[(Binding,api::ChatValue)],revision:u64,allowed:bool,now:u64)->io::Result<Vec<Event>> {
            let mut events=std::mem::take(&mut self.ready);
            for (&chat,side) in &mut self.forks {
                if side.ended{continue}
                let advanced=(||->io::Result<()>{
                // The opening requested a fresh verified observation. An older cached hook set cannot refuse it.
                let observed=side.required.is_none_or(|required|revision>=required);
                let parent=valid.iter().find(|(binding,_)|binding.process==side.parent.process
                    &&binding.session==side.parent.session&&binding.terminal==side.parent.terminal);
                if (!allowed||side.binding.is_none()&&observed&&parent.is_none()||side.until.is_some_and(|until|now>=until))&&!side.closing{side.stop("The side conversation's authority changed or its opening expired.".into())?;}
                if side.opening&&!side.submitted&&!side.closing&&side.required.is_some_and(|required|revision>=required) {
                    let (parent,state)=parent.expect("the fresh observation verified the side's parent");
                    side.parent=parent.clone();side.value.model=state.model.clone();side.value.model_label=state.model_label.clone();
                    let pinned=pinned(state.model.as_deref(),state.effort.as_deref());
                    let (parent,session,tape,section,readonly)=(side.parent.clone(),side.session.clone(),side.tape.clone(),side.section.clone(),side.readonly);
                    side.worker.submit(1,move||spawn(&parent,&session,readonly,&pinned,&tape,&section))?;side.submitted=true;
                }
                if side.opening&&side.submitted {
                    let mut result=None;side.worker.drain_with(|done,cancelled|if done.id==1{result=Some((done.value,cancelled))})?;
                    if let Some((result,cancelled))=result {
                        side.opening=false;side.worker.close()?;
                        match result {
                            Some(Ok(spawn))=>{side.spawned=Some(spawn);side.required=None;if cancelled{side.stop("Side opening was canceled.".into())?;}}
                            Some(Err(error))=>{side.stop(error.to_string())?;}
                            None=>{side.stop("Side opening was canceled.".into())?;}
                        }
                    }
                }
                if side.spawned.is_some()&&(side.closing||side.required.is_some_and(|required|revision>=required)) {
                    let spawn=side.spawned.take().unwrap();let binding=Binding{chat,terminal:0,process:spawn.process.clone(),session:Some(side.session.clone()),transcript:None,directory:side.parent.directory.clone()};
                    side.channel=Some(spawn.channel);
                    if !side.closing {side.binding=Some(binding.clone());side.value.process=Some(api::ChatProcess{pid:spawn.process.pid,start:vec![spawn.process.seconds,spawn.process.microseconds],executable:spawn.process.executable.clone()});side.value.owner=spawn.process.encoded();events.push(Event::Bound{binding,value:side.value.clone()});let question=side.question.clone();side.send(&question,None,true)?;}
                }
                if !side.closing&&!side.writes.is_empty()&&let Some(binding)=&side.binding {
                    let observed=crate::process::observed::Observed::new(side.tape.clone(),format!("{}/write",side.section));
                    let checked=(||->io::Result<()>{let before=observed.sample(binding.process.pid)?;if before.process!=binding.process||before.uid!=observed.uid()?||observed.sample(binding.process.pid)?!=before{return Err(io::ErrorKind::PermissionDenied.into())}Ok(())})();
                    if let Err(error)=checked{side.stop(error.to_string())?;}
                }
                if !side.closing&&let Some(channel)=&mut side.channel {
                    let event=channel.step();
                    match event {
                        Ok(Some(Io::Stdout(bytes)))=>{let mut docs=VecDeque::new();side.lines.feed(&bytes,|_,doc|docs.push_back(doc));if let Err(error)=side.lines.check(){side.stop(error.to_string())?;}else{for doc in docs{if let Err(error)=side.receive(doc){side.stop(error.to_string())?;break}}}}
                        Ok(Some(Io::Written{tag,count,complete}))=>{if let Some(sent)=side.writes.get_mut(&tag){sent.partial|=count>0;}
                            if complete&&let Some(sent)=side.writes.remove(&tag){if let Some(id)=sent.form{side.requests.remove(&id);}if sent.open{side.until=None;if let Some(call)=side.call.take(){events.push(Event::Reply{call,outcome:Outcome::Ok(api::ChatRef{chat}.encoded())});}}if let Some(call)=sent.call{events.push(Event::Reply{call,outcome:Outcome::Ok(api::ChatSent{written:true,uncertain:false,reason:None}.encoded())});}}}
                        Ok(Some(Io::Eof{stderr:false}))=>{side.stop(side.lines.finish().err().map_or_else(||"Side process ended.".into(),|error|error.to_string()))?;}
                        Ok(Some(Io::Exit{..}))=>{side.stop("Side process ended.".into())?;}
                        Err(error)=>{side.stop(error.to_string())?;},_=>{},
                    }
                    side.publish(chat,&mut events);
                }
                Ok(())})();
                // A side's own failure, its teardown's included (its worker, its process's signal, close or reap), ends
                // that side alone: its process is dropped where it is and its calls are answered (a replay's error is
                // its recording's).
                let wound=advanced.or_else(|error|side.stop(error.to_string())).and_then(|()|side.wind(chat,&mut events));
                if let Err(error)=wound{
                    if side.tape.replaying(){return Err(error)}
                    note!("dispatch-helper: a Claude side conversation did not close cleanly: {error}");
                    side.failure.get_or_insert_with(||format!("The side conversation ended: {error}"));
                    side.closing=true;side.opening=false;side.channel=None;side.spawned=None;side.end(chat,&mut events);
                }
            }Ok(events)
        }
        pub fn finished(&self)->bool{self.forks.values().all(|side|side.ended)}
        /// Puts `channel` under side `chat` as its opened process, for tests.
        #[cfg(test)]
        pub(crate) fn opened(&mut self,chat:u32,channel:Channel){let side=self.forks.get_mut(&chat).expect("an open side");side.opening=false;side.channel=Some(channel);}
    }
}
