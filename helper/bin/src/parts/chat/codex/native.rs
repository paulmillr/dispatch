//! Codex's external JSON fields projected directly into the generated chat values.
use json::Json;
use messages::api::{ChatChoice, ChatGoal, ChatModel, ChatUsage, ChatValue};
use std::{collections::BTreeSet, io};

/// Native RPC forms and owned-side approvals; the transport retains the original request ID.
#[derive(Default)]
pub(super) struct Questions {
    forms:std::collections::BTreeMap<String,(Option<Json>,messages::api::ChatInteraction)>,
    session:Option<String>,
    seen:BTreeSet<(String,String)>,
    changes:std::collections::BTreeMap<String,Json>,
    turn:Option<String>,
    pub notice:Option<String>,
}
fn request(id:&Json)->Option<String>{match id{Json::Number(id)=>Some(format!("n:{id}")),Json::Text(id)=>Some(format!("s:{id}")),_=>None}}
fn document(fields:Vec<(&str,Json)>)->Json{Json::Object(fields.into_iter().map(|(key,value)|(key.into(),value)).collect())}
impl Questions {
    pub fn interactions(&self)->Vec<messages::api::ChatInteraction>{self.forms.values().map(|(_,form)|form.clone()).collect()}
    pub fn resolved(&mut self,id:&str){self.forms.remove(id);}
    pub fn read(&mut self,root:&Json,session:&str,side:bool)->Vec<Json>{
        let method=root.get("method").and_then(Json::text).unwrap_or("");
        let params=root.get("params").unwrap_or(&Json::Null);
        if params.get("threadId").or_else(||params.get("thread").and_then(|thread|thread.get("id"))).and_then(Json::text).is_some_and(|id|id!=session){return Vec::new()}
        if self.session.as_deref()!=Some(session){*self=Self{session:Some(session.into()),..Default::default()};}
        match method {
            "turn/started"=>self.turn=params.get("turn").and_then(|v|v.get("id")).and_then(Json::text).map(str::to_owned),
            "turn/completed"=>{let turn=params.get("turn").and_then(|v|v.get("id")).and_then(Json::text);self.forms.retain(|_,(wire,form)|wire.is_none()||form.turn.as_deref()!=turn);self.turn=None;self.changes.clear();}
            "serverRequest/resolved"=>{if let Some(id)=params.get("requestId").and_then(request){self.forms.remove(&id);}}
            "item/started"|"item/completed"|"item/fileChange/patchUpdated"=>{
                let item=params.get("item");
                let pair=if item.is_some_and(|v|v.get("type").and_then(Json::text)==Some("fileChange")){let item=item.unwrap();(item.get("id"),item.get("changes"))}else{(params.get("itemId"),params.get("changes"))};
                if let (Some(id),Some(changes))=(pair.0.and_then(Json::text),pair.1.filter(|v|v.list().is_some())){self.changes.insert(id.into(),changes.clone());}
            }
            _=>{}
        }
        if matches!(method,"item/started"|"item/completed") {
            if let Some(form)=Self::optional(params) {
                let id=form.id.clone();
                let positional=|id:&str|id.strip_prefix("item-").is_some_and(|id|!id.is_empty()&&id.bytes().all(|byte|byte.is_ascii_digit()));
                let alias=self.forms.iter().any(|(other,(wire,old))|wire.is_none()&&old.turn==form.turn&&old.questions==form.questions&&(positional(other)||positional(&id)));
                if self.seen.insert((form.turn.clone().unwrap_or_default(),id.clone()))&&!alias{self.forms.insert(id,(None,form));}
            }
            if let Some(item)=params.get("item").filter(|item|item.get("type").and_then(Json::text)==Some("userMessage")) {
                let text=item.get("content").and_then(Json::list).map(|parts|parts.iter().filter_map(|part|part.get("text").and_then(Json::text)).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                self.forms.retain(|_,(wire,form)|wire.is_some()||!form.questions.iter().all(|question|text.contains(&format!("> {}",question.text)))&&!(text.starts_with("Answers to your questions:\n")&&form.questions.iter().all(|question|text.contains(&question.text))));
            }
        }
        let Some(wire)=root.get("id").filter(|id|request(id).is_some())else{return Vec::new()};
        let id=request(wire).unwrap();
        if self.forms.contains_key(&id){return Vec::new()}
        let form=if params.get("threadId").and_then(Json::text)==Some(session) {
            match method {
                "item/tool/requestUserInput"=>Self::form(params,&id,3),
                "item/commandExecution/requestApproval"|"item/fileChange/requestApproval" if side=>self.approval(params,&id,method),
                _=>None,
            }
        }else{None};
        if let Some(form)=form{if self.seen.insert((form.turn.clone().unwrap_or_default(),id.clone())){self.forms.insert(id,(Some(wire.clone()),form));}return Vec::new()}
        if !side{return Vec::new()}
        if matches!(method,"item/commandExecution/requestApproval"|"item/fileChange/requestApproval") {
            self.notice=Some("The side agent requested an operation Dispatch could not display safely, so it was denied.".into());
            return vec![document(vec![("id",wire.clone()),("result",document(vec![("decision",Json::Text("decline".into()))]))])]
        }
        let question=method=="item/tool/requestUserInput";
        self.notice=Some(if question{"Codex sent a question this version cannot display."}else{"The side agent needs an interactive permission or answer."}.into());
        vec![document(vec![("id",wire.clone()),("error",document(vec![("code",Json::Number(if question{-32602}else{-32601})),("message",Json::Text(if question{"Unsupported side question format."}else{"This side conversation cannot answer interactive tool requests."}.into()))]))])]
    }
    fn form(params:&Json,id:&str,limit:usize)->Option<messages::api::ChatInteraction>{
        use messages::api::{ChatChoice,ChatInteraction,ChatQuestion};
        let bytes=params.write();if bytes.len()+bytes.bytes().filter(|b|*b==b'/').count()>131_072{return None}
        let thread=params.get("threadId")?.text()?;let turn=params.get("turnId")?.text()?;let item=params.get("itemId")?.text()?;
        if thread.is_empty()||turn.is_empty()||item.is_empty(){return None}
        let questions=params.get("questions")?.list()?.iter().take(limit+1).map(|row|{
            let id=row.get("id")?.text()?;let text=row.get("question")?.text()?;
            if text.is_empty()||text.len()>16_384{return None}
            let mut labels=BTreeSet::new();
            let options=match row.get("options").filter(|v|!matches!(v,Json::Null)) {
                None=>Vec::new(),Some(options)=>options.list()?.iter().take(21).map(|option|{
                    let label=option.get("label")?.text()?;if label.is_empty()||!labels.insert(label){return None}
                    Some(ChatChoice{id:label.into(),label:label.into(),detail:Some(option.get("description")?.text()?.into())})
                }).collect::<Option<Vec<_>>>()?,
            };
            if options.len()>20{return None}
            let boolean=|key|match row.get(key)?{Json::Bool(value)=>Some(*value),_=>None};
            Some(ChatQuestion{id:id.into(),header:row.get("header")?.text()?.into(),text:text.into(),secret:boolean("isSecret")?,multiple:false,custom:boolean("isOther")?||options.is_empty(),options,content:Vec::new()})
        }).collect::<Option<Vec<_>>>()?;
        if questions.is_empty()||questions.len()>limit||!crate::parts::chat::valid_questions(&questions){return None}
        let blocking=match params.get("isBlocking"){Some(Json::Bool(value))=>*value,None|Some(Json::Null)=>true,_=>return None};
        Some(ChatInteraction{id:id.into(),key:None,approval:false,blocking,questions,turn:Some(turn.into()),record:Some(format!("tool-{item}"))})
    }
    pub(super) fn optional(params:&Json)->Option<messages::api::ChatInteraction>{
        let item=params.get("item")?;
        if !matches!(item.get("type")?.text()?,"agentMessage"|"AgentMessage"){return None}
        let id=item.get("id")?.text()?.to_owned();if id.is_empty(){return None}
        let rows=item.get("questions")?.list()?;if rows.is_empty()||rows.len()>20{return None}
        let rows=rows.iter().enumerate().map(|(index,row)|{
            let title=row.get("title")?.text()?;
            if title.trim().is_empty(){return None}
            let mut fields=vec![("id",Json::Text(index.to_string())),("header",Json::Text(format!("Question {}",index+1))),("question",Json::Text(title.into())),("isOther",Json::Bool(true)),("isSecret",Json::Bool(false))];
            if let Some(options)=row.get("options").filter(|value|!matches!(value,Json::Null)) {
                fields.push(("options",Json::List(options.list()?.iter().map(|option|Some(document(vec![("label",Json::Text(option.text()?.into())),("description",Json::Text(String::new()))]))).collect::<Option<Vec<_>>>()?)));
            }
            Some(document(fields))
        }).collect::<Option<Vec<_>>>()?;
        Self::form(&document(vec![("threadId",params.get("threadId")?.clone()),("turnId",params.get("turnId")?.clone()),("itemId",Json::Text(id.clone())),("isBlocking",Json::Bool(false)),("questions",Json::List(rows))]),&id,20)
    }
    pub fn resumed(&mut self,turns:&[Json],session:&str){
        if self.session.as_deref()!=Some(session){*self=Self{session:Some(session.into()),..Default::default()};}
        for turn in turns {
            let Some(id)=turn.get("id").and_then(Json::text)else{continue};
            let Some(items)=turn.get("items").and_then(Json::list)else{continue};
            for (index,item) in items.iter().enumerate() {
                let Some(key)=item.get("id").and_then(Json::text)else{continue};
                if item.get("type").and_then(Json::text)!=Some("agentMessage"){continue}
                if items[index+1..].iter().any(|item|item.get("type").and_then(Json::text)==Some("userMessage")){self.seen.insert((id.into(),key.into()));continue}
                let _=self.read(&document(vec![("method",Json::Text("item/completed".into())),("params",document(vec![("threadId",Json::Text(session.into())),("turnId",Json::Text(id.into())),("item",item.clone())]))]),session,false);
            }
        }
    }
    fn answers<'a>(form:&'a messages::api::ChatInteraction,params:&messages::api::ChatAnswerParams)->io::Result<Vec<(&'a messages::api::ChatQuestion,Option<String>)>> {
        use messages::api::ChatReply;
        let mut seen=BTreeSet::new();
        if params.answers.len()!=form.questions.len()||params.answers.iter().any(|answer|!seen.insert(&answer.question)||!form.questions.iter().any(|q|q.id==answer.question)){return Err(io::ErrorKind::InvalidInput.into())}
        form.questions.iter().map(|question|{
            let answer=&params.answers.iter().find(|answer|answer.question==question.id).ok_or(io::ErrorKind::InvalidInput)?.reply;
            let value=match answer{
                ChatReply::Skip=>None,
                ChatReply::Text(value)if question.custom&&!value.text.trim().is_empty()&&value.text.len()<=16_384=>Some(value.text.clone()),
                ChatReply::Options(value)if value.indices.len()==1=>Some(question.options.get(usize::from(value.indices[0])).ok_or(io::ErrorKind::InvalidInput)?.label.clone()),
                _=>return Err(io::ErrorKind::InvalidInput.into()),
            };Ok((question,value))
        }).collect()
    }
    pub fn submission(&self,params:&messages::api::ChatAnswerParams,session:&str)->io::Result<Option<String>> {
        if self.session.as_deref()!=Some(session){return Err(io::Error::other("question: The native conversation changed."))}
        let (wire,form)=self.forms.get(&params.interaction).ok_or_else(||io::Error::other("question: The native question changed."))?;
        if wire.is_some(){return Ok(None)}
        let rows=Self::answers(form,params)?.into_iter().map(|(question,answer)|format!("{}\n{}",question.text,answer.as_deref().unwrap_or("Skipped"))).collect::<Vec<_>>();
        Ok(Some("Answers to your questions:\n\n".to_owned()+&rows.join("\n\n")))
    }
    fn approval(&self,params:&Json,id:&str,method:&str)->Option<messages::api::ChatInteraction>{
        use messages::api::{ChatChoice,ChatContent,ChatContentCode,ChatInteraction,ChatQuestion};
        let turn=params.get("turnId")?.text()?;
        if self.turn.as_deref()!=Some(turn)||self.forms.values().any(|(_,form)|form.approval){return None}
        let item=params.get("itemId").and_then(Json::text).unwrap_or("");
        let (title,operation)=if method=="item/commandExecution/requestApproval"{
            if params.get("command")?.text()?.trim().is_empty(){return None}("Allow command?",params.clone())
        }else{
            let changes=self.changes.get(item).filter(|v|v.list().is_some_and(|v|!v.is_empty()))?;
            ("Allow file changes?",document(vec![("changes",changes.clone()),("request",params.clone())]))
        };
        let text=operation.write_pretty(false);if text.is_empty()||text.chars().count()>32_768{return None}
        Some(ChatInteraction{id:id.into(),key:None,approval:true,blocking:true,turn:Some(turn.into()),record:(!item.is_empty()).then(||format!("tool-{item}")),questions:vec![ChatQuestion{id:"approval".into(),header:title.into(),text:text.clone(),secret:false,multiple:false,custom:false,options:["Allow","Deny"].into_iter().map(|label|ChatChoice{id:label.into(),label:label.into(),detail:None}).collect(),content:vec![ChatContent::Code(ChatContentCode{language:"json".into(),text})]}]})
    }
    pub fn answer(&self,params:&messages::api::ChatAnswerParams,session:&str)->io::Result<Json>{
        if self.session.as_deref()!=Some(session){return Err(io::Error::other("question: The native conversation changed."))}
        use messages::api::ChatReply;
        let (wire,form)=self.forms.get(&params.interaction).ok_or_else(||io::Error::other("question: The native question changed."))?;
        let result=if form.approval {
            let allow=self.turn==form.turn&&params.answers.iter().any(|answer|answer.question=="approval"&&matches!(&answer.reply,ChatReply::Options(value)if value.indices==[0]));
            document(vec![("decision",Json::Text(if allow{"accept"}else{"decline"}.into()))])
        }else{
            let rows=Self::answers(form,params)?.into_iter().map(|(question,value)|(question.id.clone(),document(vec![("answers",Json::List(value.into_iter().map(Json::Text).collect()))]))).collect();
            document(vec![("answers",Json::Object(rows))])
        };
        Ok(document(vec![("id",wire.as_ref().ok_or(io::ErrorKind::InvalidInput)?.clone()),("result",result)]))
    }
}

pub fn goal(value: &Json) -> Option<ChatGoal> {
    Some(ChatGoal {
        objective: value.get("objective")?.text()?.into(),
        status: value.get("status")?.text()?.into(),
        tokens: value.get("tokensUsed").and_then(Json::number).unwrap_or(0).try_into().ok(),
        seconds: value.get("timeUsedSeconds").and_then(Json::number).unwrap_or(0).try_into().ok(),
        budget: value.get("tokenBudget").and_then(Json::number).and_then(|n| n.try_into().ok()),
    })
}

/// A null native name clears the title; decoding does not establish process ownership.
pub fn title(value: &Json) -> Option<String> {
    value.get("threadName").or_else(|| value.get("name")).and_then(Json::text).map(str::to_owned)
}

pub fn settings(value: &Json, state: &mut ChatValue) {
    state.mode = value.get("collaborationMode").or_else(|| value.get("collaboration_mode"))
        .and_then(|v| v.get("mode")).and_then(Json::text).map(str::to_owned);
    state.model = value.get("model").and_then(Json::text).map(str::to_owned);
    state.effort = value.get("effort").or_else(|| value.get("reasoning_effort"))
        .and_then(Json::text).map(str::to_owned);
    state.fast = value.get("serviceTier").and_then(Json::text) == Some("priority");
}

pub fn usage(value: &Json) -> Option<ChatUsage> {
    let api = value.get("tokenUsage");
    let info = api.or_else(|| value.get("info"))?;
    let count = |value: Option<&Json>| value.and_then(Json::number).and_then(|n| u64::try_from(n).ok());
    let field = |object: Option<&Json>, native, retained| {
        count(object.and_then(|v| v.get(if api.is_some() { native } else { retained })))
    };
    let total = info.get(if api.is_some() { "total" } else { "total_token_usage" });
    let last = info.get(if api.is_some() { "last" } else { "last_token_usage" });
    let input = field(total, "inputTokens", "input_tokens");
    let output = field(total, "outputTokens", "output_tokens");
    let last = field(last, "totalTokens", "total_tokens").and_then(|n| n.try_into().ok());
    let window = field(Some(info), "modelContextWindow", "model_context_window").and_then(|n| n.try_into().ok());
    let cost = info.get("total_cost_usd").and_then(|v| match v {
        Json::Number(n) => Some(*n as f64), Json::Decimal(n) => n.parse::<f64>().ok(), _ => None,
    }).filter(|n| n.is_finite() && *n >= 0.0);
    (input.is_some() || output.is_some() || last.is_some() || window.is_some() || cost.is_some())
        .then_some(ChatUsage { input, output, last, window, cost_usd: cost, subscription: None })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub model: ChatModel,
    pub native: String,
    pub description: String,
    pub default: bool,
    pub hidden: bool,
    pub tiers: Vec<ChatChoice>,
    pub tier: Option<String>,
    pub inputs: Vec<String>,
    pub personality: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub cursor: Option<String>,
}

/// A native conversation is never an ephemeral child.
pub fn location(thread:&Json)->Option<(&str,Option<&str>)> {
    let id=thread.get("id")?.text()?;let source=thread.get("source")?.text()?;
    if !super::super::hooks::uuid(id)||!["cli","vscode","exec"].contains(&source)
        ||thread.get("ephemeral")!=Some(&Json::Bool(false))
        ||thread.get("parentThreadId").is_some_and(|value|!matches!(value,Json::Null)){return None}
    Some((id,thread.get("path").and_then(Json::text).filter(|path|path.starts_with('/')&&path.ends_with(".jsonl"))))
}

/// Automatic discovery selects user threads. A native status report selects its exact identity.
pub fn main(thread:&Json)->Option<(&str,Option<&str>)> {
    let location=location(thread)?;
    let user=thread.get("threadSource").and_then(Json::text)==Some("user")
        ||thread.get("source").and_then(Json::text)==Some("cli")&&thread.get("threadSource").is_none_or(|value|matches!(value,Json::Null));
    user.then_some(location)
}

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "Invalid Codex model catalog") }
fn fields(value: &Json) -> io::Result<&Json> {
    let Json::Object(fields) = value else { return Err(invalid()) };
    if fields.len() > 16_384 { return Err(invalid()) }
    Ok(value)
}
fn text(value: Option<&Json>) -> io::Result<Option<String>> {
    match value { None | Some(Json::Null) => Ok(None), Some(value) => value.text().map(|v| Some(v.into())).ok_or_else(invalid) }
}
fn string(value: &Json, name: &str) -> io::Result<String> { text(value.get(name))?.ok_or_else(invalid) }
fn flag(value: &Json, name: &str, default: Option<bool>) -> io::Result<bool> {
    match value.get(name) { Some(Json::Bool(v)) => Ok(*v), None => default.ok_or_else(invalid), _ => Err(invalid()) }
}
fn array(value: &Json) -> io::Result<&[Json]> {
    let values = value.list().ok_or_else(invalid)?;
    if values.len() > 16_384 { return Err(invalid()) }
    Ok(values)
}
fn choices(value: &Json, id: &str, label: Option<&str>) -> io::Result<Vec<ChatChoice>> {
    let mut seen = BTreeSet::new();
    array(value)?.iter().map(|value| {
        let value = fields(value)?;
        let id = string(value, id)?;
        if id.is_empty() || !seen.insert(id.clone()) { return Err(invalid()) }
        Ok(ChatChoice { label: label.map(|key| string(value, key)).transpose()?.unwrap_or_else(|| id.clone()),
            id, detail: Some(string(value, "description")?) })
    }).collect()
}

/// Preserve model/list's native order, optional fields and the original bounded-page contract.
pub fn catalog(bytes: &[u8]) -> io::Result<Catalog> {
    if bytes.len() > 4 * 1_048_576 { return Err(invalid()) }
    let value = Json::parse(std::str::from_utf8(bytes).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let value = fields(&value)?;
    let mut seen = BTreeSet::new();
    let models = array(value.get("data").ok_or_else(invalid)?)?.iter().map(|value| {
        let value = fields(value)?;
        let id = string(value, "id")?;
        let native = string(value, "model")?;
        let effort = string(value, "defaultReasoningEffort")?;
        if id.is_empty() || native.is_empty() || effort.is_empty() || !seen.insert(id.clone()) { return Err(invalid()) }
        let description = string(value, "description")?;
        Ok(Model {
            model: ChatModel { choice: ChatChoice { id, label: string(value, "displayName")?, detail: Some(description.clone()) },
                efforts: choices(value.get("supportedReasoningEfforts").ok_or_else(invalid)?, "reasoningEffort", None)?, default: Some(effort) },
            native, description, default: flag(value, "isDefault", None)?, hidden: flag(value, "hidden", None)?,
            tiers: value.get("serviceTiers").map(|v| choices(v, "id", Some("name"))).transpose()?.unwrap_or_default(),
            tier: text(value.get("defaultServiceTier"))?,
            inputs: match value.get("inputModalities") { Some(v) => array(v)?.iter().map(|v| text(Some(v))?.ok_or_else(invalid)).collect::<io::Result<_>>()?,
                None => vec!["text".into(), "image".into()] },
            personality: flag(value, "supportsPersonality", Some(false))?,
        })
    }).collect::<io::Result<_>>()?;
    Ok(Catalog { models, cursor: text(value.get("nextCursor"))? })
}

#[cfg(test)]
#[path="menu.test.rs"]
mod menu_tests;
#[cfg(test)]
#[path="native.test.rs"]
mod tests;

/// Pure terminal decisions ported from upstream Codex's menu and command reader.
/// These are internal actions; the shared terminal owner authenticates and receipts each write.
pub(crate) mod menu {
use messages::api::{ChatChoice as Choice,ChatInteraction as Interaction,ChatQuestion as Question};
use std::io;
use term::Key;
pub struct Binding {pub session:String}
pub struct Screen {pub text:String}
#[derive(Clone)]
pub enum Input {Paste(String),Key(Key),Raw(Vec<u8>),Submit(String,bool),Line(String),Attached(String,Vec<messages::api::ChatAttachment>)}
pub enum Answer {Text(String),Options(Vec<usize>)}
pub struct Selection {pub model:String,pub effort:Option<String>}
#[derive(Default)]
pub struct Menu {pub fast:Option<bool>,pub default:Option<String>,pub result:Option<(String,String)>,pub choices:Vec<Choice>,pub current:Option<String>}
pub enum Step {Keys(Vec<Input>),Submit(Vec<Input>),Done(Menu),Ask(Interaction),Wait,Fail(io::Error)}
pub(crate) fn quoted(path:&str)->String{
    let plain=|c:char|c.is_ascii_alphanumeric()||matches!(c,'/'|'.'|'_'|'-'|'+'|','|'@'|'%'|':');
    if path.chars().all(plain){path.into()}else if !path.contains('\''){format!("'{path}'")}else{path.chars().fold(String::new(),|mut out,c|{if !plain(c){out.push('\\');}out.push(c);out})}
}
type Error=io::Error;
fn failure(code:&str,message:&str)->io::Error {io::Error::other(format!("{code}: {message}"))}
#[derive(Default)]
pub(crate) struct Walk {
    pub labels: Vec<(String, String)>,
    pub opening: bool,
    before: Option<String>,
    scope: Option<Interaction>,
    decision: Option<usize>,
    submitted: bool,
    /// Why the walk gave up, reported once the menu it opened is closed.
    failure: Option<Error>,
}

impl Walk {
    pub fn answer(&mut self, id: &str, answers: &[(String, Answer)]) -> Result<(), Error> {
        let scope = self
            .scope
            .as_ref()
            .filter(|scope| scope.id == id)
            .ok_or_else(|| failure("question", "The model confirmation changed."))?;
        let [(key, Answer::Options(choices))] = answers else {
            return Err(failure("question", "Choose one scope."));
        };
        let [choice] = choices.as_slice() else {
            return Err(failure("question", "Choose one scope."));
        };
        if key != "scope" || *choice >= scope.questions[0].options.len() {
            return Err(failure("question", "The model confirmation changed."));
        }
        self.decision = Some(*choice);
        Ok(())
    }
}

/// AgentModelMenu.isFooter (AgentModelMenu.swift:29-31).
fn footer(line: &str) -> bool {
    line.contains("esc to go back") || line.starts_with("enter ") && line.ends_with(" · esc back")
}

/// Foundation's .newlines separators (`components(separatedBy: .newlines)`).
const NEWLINES: [char; 7] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
];

/// `components(separatedBy: .newlines)`, each trimmed.
fn rows(text: &str) -> Vec<&str> {
    text.split(NEWLINES).map(str::trim).collect()
}

/// Upstream ChatNativePrompt (ChatCommands.swift:104-145): an agent prompt screen, numbered
/// choices above its footer, under a known planning/review/goal/question title, or a
/// single-choice settings menu (`settings`) under any title but the model picker's.
pub struct Prompt {
    pub title: String,
    pub choices: Vec<(u32, String)>,
    /// A settings menu's description column, with its wrapped lines; None on known prompts.
    pub details: Vec<Option<String>>,
    pub selected: u32,
    pub approval: bool,
}

/// The footers of Codex's single-choice settings menus (Codex 0.166 `/permissions` and its
/// Full Access confirmation, `/usage`): Enter acts on the selected choice, Esc closes.
fn settings(footer: &str) -> bool {
    footer == "enter select · esc back" || footer == "enter open · esc back"
}

/// Titles of the menus `step` walks for the model picker: never a chat question or a surface.
fn walked(line: &str) -> bool {
    line == "Select Model"
        || line == "Select Model and Effort"
        || line.starts_with("Select Reasoning Level for ")
        || line == "Advanced Reasoning"
        || line == "Apply reasoning change"
}

/// A settings choice's label and description: the columns are two or more spaces apart.
fn columns(label: &str) -> (&str, Option<&str>) {
    match label.find("  ") {
        Some(at) => (&label[..at], Some(label[at..].trim()).filter(|detail| !detail.is_empty())),
        None => (label, None),
    }
}

/// Codex's own screen covering the composer that only the terminal can drive (Codex 0.166:
/// `/hooks`, `/config`, `/experimental`, the `/usage` report, the `/resume` picker, the
/// `/diff` pager): its footer offers one of these keys. None at the composer, while a turn
/// runs, for prompts Chat presents (`prompt`), the model picker's menus and the goal editor.
pub fn surface(screen: &str) -> Option<&'static str> {
    const CLOSE: [&str; 7] =
        ["esc back", "esc close", "esc exit", "esc save/close", "esc clear search/close", "esc to go back", "q close"];
    if screen.len() > 65_536 {
        return None;
    }
    let lines = rows(screen);
    let tail: Vec<&str> = lines.iter().rev().filter(|line| !line.is_empty()).take(3).copied().collect();
    if tail.iter().any(|line| line.contains("esc to interrupt")) {
        return None;
    }
    let covered = tail.iter().take(2).any(|line| {
        line.split('·')
            .flat_map(|part| part.split("  "))
            .any(|part| CLOSE.contains(&part.trim()))
    });
    if !covered || prompt(screen).is_some() || editor(screen).is_some() || lines.iter().any(|line| walked(line)) {
        return None;
    }
    Some("Codex has a menu open in Terminal. Finish or close it there to continue in Chat.")
}

fn numbered(line: &str) -> Option<(bool, u32, &str)> {
    let marked = line.strip_prefix('›');
    let rest = marked.map_or(line, str::trim_start);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let label = rest[digits..].strip_prefix('.')?;
    let trimmed = label.trim_start();
    ((1..=3).contains(&digits) && trimmed.len() < label.len() && !trimmed.is_empty())
        .then(|| (marked.is_some(), rest[..digits].parse().unwrap(), trimmed))
}

pub fn prompt(screen: &str) -> Option<Prompt> {
    let lines = rows(screen);
    let end = lines.iter().rposition(|line| line.contains("enter to submit answer") || footer(line) || *line=="Press enter to confirm or esc to cancel")?;
    if screen.len()>65_536 || !lines[end+1..].iter().all(|line|line.is_empty()){return None}
    let raw=screen.split(NEWLINES).collect::<Vec<_>>();
    let known=(0..end).rev().find(|&index| {
        let line=lines[index];
        line=="Would you like to run the following command?" || line.starts_with("Question ")
            || line.contains("Implement this plan?") || line.contains("Would you like to implement")
            || line=="Select a review preset" || line.starts_with("Replace goal")
            || line.starts_with("Replace the current goal") || line=="Resume paused goal?"
    });
    let menu=known.is_none()&&settings(lines[end]);
    let (start,first)=match known {
        Some(start)=>(start,(start+1..end).find(|&index|numbered(lines[index]).is_some())?),
        // Settings menus under the heading right above their choices (the model picker's menus are walked instead).
        None=>{
            if !menu||lines.iter().any(|line|line.contains("esc to interrupt")){return None}
            // A description that wraps continues under its column, indented past the choice's number.
            let wrapped=|index:usize|raw[index].len()-raw[index].trim_start().len()>=6;
            let mut first=None;
            for index in (0..end).rev() {
                if numbered(lines[index]).is_some(){first=Some(index);}
                else if !lines[index].is_empty()&&!wrapped(index)&&first.is_some(){break}
            }
            let first=first?;
            let bottom=(0..first).rev().find(|&index|!lines[index].is_empty())?;
            let top=(0..=bottom).rev().take_while(|&index|!lines[index].is_empty()).last()?;
            if lines[top..=bottom].iter().any(|line|walked(line)){return None}
            (top,first)
        }
    };
    let (mut choices,mut more,mut selected,mut indent)=(Vec::<(u32,String)>::new(),Vec::<Vec<&str>>::new(),None,0);
    for index in first..end {
        if let Some((marked,number,label))=numbered(lines[index]) {
            indent=raw[index].trim_end().strip_suffix(label)?.chars().count();
            choices.push((number,label.to_owned()));more.push(Vec::new());if marked{if selected.replace(number).is_some(){return None}}
        }else if !lines[index].is_empty() {
            if raw[index].chars().take_while(|c|c.is_whitespace()).count()<indent{return None}
            more.last_mut()?.push(lines[index]);
        }
    }
    let mut numbers=choices.iter().map(|(number,_)|*number).collect::<Vec<_>>();numbers.sort_unstable();numbers.dedup();
    if numbers.len()!=choices.len()||choices.len()>20{return None}
    let (choices,details)=if menu {
        choices.into_iter().zip(more).map(|((number,label),more)|{
            let (label,detail)=columns(&label);
            let detail=detail.into_iter().chain(more).collect::<Vec<_>>().join(" ");
            ((number,label.to_owned()),(!detail.is_empty()).then_some(detail))
        }).unzip()
    }else{
        let details=vec![None;choices.len()];
        (choices.into_iter().zip(more).map(|((number,mut label),more)|{for line in more{label.push(' ');label.push_str(line);}(number,label)}).collect(),details)
    };
    Some(Prompt{title:lines[start..first].iter().filter(|line|!line.is_empty()).copied().collect::<Vec<_>>().join("\n"),choices,details,selected:selected?,approval:lines[start]=="Would you like to run the following command?"})
}

pub fn interaction(session:&str,screen: &Screen) -> Option<Interaction> {
    if session.is_empty(){return None}let prompt = prompt(&screen.text)?;if prompt.approval{return None}
    let options = prompt.choices.iter().zip(&prompt.details).map(|((number, label), detail)| Choice {
        id: number.to_string(),
        label: label.clone(),
        detail: detail.clone(),
    });
    Some(Interaction {
        key: None,
        turn: None,
        record: None,
        id: format!("prompt:{session}:{}", prompt.title),
        approval: false,
        blocking: true,
        questions: vec![Question {
            id: "prompt".into(),
            header: prompt.title.lines().next().unwrap_or_default().into(),
            text: prompt.title.clone(),
            secret: false,
            options: options.collect(),
            multiple: false,
            custom: false,
            content: Vec::new(),
        }],
    })
}

pub fn choose(session:&str,form:&Interaction,choice:Option<u32>,screen:&Screen)->Step {
    let Some(current)=interaction(session,screen)else{return Step::Done(Menu::default())};
    if current!=*form{return Step::Fail(failure("question","The native prompt changed."))}
    let prompt=prompt(&screen.text).expect("verified native prompt");
    let Some(choice)=choice else{return Step::Keys(vec![Input::Key(Key::Escape)])};
    let Some((target,_))=prompt.choices.get(choice as usize)else{return Step::Fail(failure("question","The native prompt changed."))};
    Step::Keys(vec![Input::Key(match target.cmp(&prompt.selected){std::cmp::Ordering::Equal=>Key::Enter,std::cmp::Ordering::Greater=>Key::Down,std::cmp::Ordering::Less=>Key::Up})])
}

/// ChatNativeGoalStatus (ChatCommands.swift): the latest /goal report, (text, has a goal); only
/// a complete report not followed by later output or another /goal.
pub fn goal(screen: &str) -> Option<(String, bool)> {
    const EMPTY: &str = "No goal is currently set.";
    let lines = rows(screen);
    let empty =
        |line: &str| line == EMPTY || line.starts_with("• Usage: /goal ") && line.ends_with(EMPTY);
    let start = lines
        .iter()
        .rposition(|line| line.starts_with("Status:") || empty(line))?;
    let (end, report) = if empty(lines[start]) {
        (start, (EMPTY.to_owned(), false))
    } else {
        // SSH can deliver the heading and objective before the footer: an incomplete report
        // never clears the live goal.
        let footer = start
            + lines[start..]
                .iter()
                .position(|line| line.starts_with("Commands: /goal"))?;
        if !lines[start..footer]
            .iter()
            .any(|line| line.starts_with("Objective:"))
        {
            return None;
        }
        (footer, (lines[start..footer].join("\n"), true))
    };
    let mut tail = lines[end + 1..].iter().skip_while(|line| line.is_empty());
    let composer = tail.clone().next().is_none_or(|line| line.starts_with('›'));
    (composer && !tail.any(|line| line.contains("/goal"))).then_some(report)
}

/// ChatNativeGoalEditor (ChatCommands.swift): the objective in Codex's goal editor ("" for its
/// placeholder), only while the editor is the last thing on screen.
pub fn editor(screen: &str) -> Option<String> {
    let lines = rows(screen);
    let start = lines
        .iter()
        .rposition(|line| *line == "▌ Edit goal" || *line == "Edit goal")?;
    let end = start + lines[start..].iter().position(|line| footer(line))?;
    if !lines[end + 1..].iter().all(|line| line.is_empty()) {
        return None;
    }
    let marker = if lines[start].starts_with('▌') {
        '▌'
    } else {
        '›'
    };
    let content = lines[start + 1..end]
        .iter()
        .filter_map(|line| line.strip_prefix(marker).map(str::trim))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some(match content.as_str() {
        "Type a goal objective and press Enter" => String::new(),
        _ => content,
    })
}

/// ChatNativeFork.notice: what Codex prints once /fork created the fork.
pub const FORK: &str = "• Fork created. You can continue here.";

/// ChatNativeFork.created: a new fork notice appeared.
pub fn forked(before: &str, screen: &str) -> bool {
    let count = |text| rows(text).iter().filter(|line| **line == FORK).count();
    count(screen) > count(before)
}

/// ChatNativeReport.text (ChatCommands.swift): the report of /pwd, /recap, /ps or /mcp, once a
/// new copy is the last item above the idle composer.
pub fn report(command: &str, before: &str, screen: &str) -> Option<String> {
    let heading = |line: &str| match command {
        "/pwd" => line.starts_with("• Current working directory:"),
        "/recap" => line.starts_with("↳ Recap:"),
        "/ps" => line == "Background terminals",
        "/mcp" => line.ends_with("MCP Tools"),
        "/goal clear" => line == "• Goal cleared",
        "/goal" => line.starts_with("Status:") || line.ends_with("No goal is currently set."),
        _ => false,
    };
    let raw: Vec<_> = screen.split(NEWLINES).collect();
    let current: Vec<_> = raw.iter().map(|line| line.trim()).collect();
    let count = |lines: &[&str]| lines.iter().filter(|line| heading(line)).count();
    if screen.len() > 65_536 || count(&current) <= count(&rows(before)) {
        return None;
    }
    let composer = current.iter().rposition(|line| line.starts_with('›'))?;
    let start = current[..composer].iter().rposition(|line| heading(line))?;
    let after = &current[composer + 1..];
    if after.iter().filter(|line| !line.is_empty()).count() > 2
        || after.iter().any(|line| line.contains("esc to interrupt"))
    {
        return None;
    }
    let mut body = &current[start..composer];
    // Lists hold indented "•" items; single reports end at the next item.
    let list = matches!(command, "/ps" | "/mcp");
    if body[1..].iter().any(|line| {
        line.starts_with('■')
            || line.starts_with('›')
            || line.contains("esc to interrupt")
            || !list && (line.starts_with('•') || line.starts_with('↳'))
    }) {
        return None;
    }
    if list {
        let end = raw[start + 1..composer].iter().position(|line| {
            !line.trim().is_empty() && !line.starts_with(char::is_whitespace)
        });
        if let Some(end) = end { body = &body[..end + 1]; }
    }
    for _ in 0..body.len(){if body.last()!=Some(&""){break}body=&body[..body.len()-1];}
    if list && body.len() == 1 {
        return None;
    }
    let after = |text: &str, prefix: &str| text[prefix.len()..].trim().to_owned();
    Some(match command {
        "/goal" => goal(screen)?.0,
        "/goal clear" => "Goal cleared.".into(),
        // A long path wraps onto indented continuation lines.
        "/pwd" => after(&body.concat(), "• Current working directory:"),
        "/recap" => {
            let lines = body.iter().filter(|line| !line.is_empty());
            let next = lines.clone().position(|line| line.starts_with("Next:"));
            let (summary, next): (Vec<_>, Vec<_>) = lines
                .enumerate()
                .partition(|(index, _)| next.is_none_or(|next| *index < next));
            let summary = summary
                .into_iter()
                .map(|(_, line)| *line)
                .collect::<Vec<_>>();
            let text = after(&summary.join(" "), "↳ Recap:");
            match next.is_empty() {
                true => text,
                false => {
                    let next = next.into_iter().map(|(_, line)| *line).collect::<Vec<_>>();
                    text + "\n\n" + &next.join(" ")
                }
            }
        }
        _ => {
            let items = body[1..].iter().skip_while(|line| line.is_empty());
            items.copied().collect::<Vec<_>>().join("\n")
        }
    })
}

#[derive(Clone)]
pub struct Status {
    pub session: String,
    pub name: Option<String>,
    pub mode: Option<String>,
    pub text: String,
}

/// Codex 0.178's /status panel (">_ Session status", tabs Overview, Configuration and Session, the footer
/// "←/→ tabs · … · esc close"): the shown tab's "Key: value" rows, or None when the panel is not up.
pub fn panel(screen: &str) -> Option<Vec<(String, String)>> {
    let lines: Vec<&str> = screen.split(NEWLINES).map(str::trim).collect();
    let footer = lines.iter().rposition(|line| !line.is_empty())?;
    if !(lines[footer].starts_with("←/→ tabs") && lines[footer].ends_with("esc close")) {
        return None;
    }
    let title = lines[..footer].iter().rposition(|line| line.starts_with(">_ Session status"))?;
    let tabs = title + 1 + lines[title + 1..footer].iter().position(|line| !line.is_empty())?;
    if lines[tabs].split_whitespace().collect::<Vec<_>>() != ["Overview", "Configuration", "Session"] {
        return None;
    }
    Some(lines[tabs + 1..footer].iter().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        (!key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '.')
            && value.starts_with(char::is_whitespace))
            .then(|| (key.to_owned(), value.trim().to_owned()))
    }).collect())
}

/// The panel's rows gathered over its tabs, once they hold the session and its permissions (as the inline report).
pub fn gathered(fields: &[(String, String)]) -> Option<Status> {
    let field = |key: &str| fields.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
    let session = field("Session").filter(|id| crate::parts::chat::hooks::uuid(id))?;
    field("Permissions")?;
    Some(Status {
        session,
        name: field("Thread name"),
        mode: field("Collaboration mode").map(|mode| mode.to_lowercase()),
        text: fields.iter().map(|(key, value)| format!("{key}: {value}")).collect::<Vec<_>>().join("\n"),
    })
}

pub fn status(screen: &str) -> Option<Status> {
    let lines: Vec<&str> = screen.split(NEWLINES).collect();
    let border = |character: char| character.is_whitespace() || character == '│';
    let stripped: Vec<&str> = lines.iter().map(|line| line.trim_matches(border)).collect();
    let start = stripped
        .iter()
        .rposition(|line| line.starts_with("Model:"))?;
    let end = if lines[start].contains('│') {
        start + lines[start..].iter().position(|line| line.contains('╰'))?
    } else {
        let next = stripped[start..]
            .iter()
            .position(|line| line.starts_with(['›', '•', '■']));
        next.map_or(lines.len(), |offset| start + offset)
    };
    // A report superseded by another transcript item is not this command's response.
    // The end prompt itself can still contain the echoed command.
    if stripped.iter().skip(end).any(|line| line.starts_with(['•', '■']))
        || lines.iter().skip(end).any(|line| line.contains("/status"))
    {
        return None;
    }
    let mut content = stripped[start..end].to_vec();
    for _ in 0..content.len() {if content.last()!=Some(&""){break}content.pop();}
    let field = |key: &str| {
        let line = content.iter().find(|line| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        })?;
        Some(line[key.len() + 1..].trim().to_owned())
    };
    let session = field("Session").filter(|id| crate::parts::chat::hooks::uuid(id))?;
    field("Permissions")?;
    Some(Status {
        session,
        name: field("Thread name"),
        mode: field("Collaboration mode").map(|mode| mode.to_lowercase()),
        text: content.join("\n"),
    })
}

/// A model's name however Codex spells it: since 0.180 its menu and footer say "GPT-5.6 Sol" where its catalog says
/// "GPT-5.6-Sol".
fn plain(name: &str) -> String {
    name.chars().map(|c| if c == '-' { ' ' } else { c.to_ascii_lowercase() }).collect()
}

/// A walked menu's choice: whether it is the selected one, and its text after the number. Codex numbers only the first
/// nine (its number keys); the names after them stand where a two-digit number would leave them.
fn choice(raw: &str) -> Option<(bool, &str)> {
    let line = raw.trim();
    let selected = line.starts_with('›');
    let line = line.trim_start_matches('›').trim_start();
    if let Some((number, value)) = line.split_once(". ") {
        if (1..=3).contains(&number.len()) && number.bytes().all(|byte| byte.is_ascii_digit()) {
            return Some((selected, value));
        }
    }
    let name = raw.strip_prefix(['›', ' '])?.strip_prefix("     ")?;
    (!name.starts_with(char::is_whitespace) && !name.is_empty()).then_some((selected, line))
}

pub fn step(binding: &Binding, goal: &Selection, screen: &Screen, walk: &mut Walk) -> Step {
    if screen.text.len() > 65_536 {
        return Step::Fail(failure("menu", "The Codex menu is too large."));
    }
    // An explicit settings request captures its baseline before accepting a completion.
    // A menu observation without a request can still recognize an already completed selection.
    let opening = std::mem::take(&mut walk.opening);
    if opening {
        walk.before = Some(screen.text.clone());
    }
    let lines: Vec<_> = screen.text.lines().map(str::trim).collect();
    let title = lines.iter().rposition(|line| {
        *line == "Select Model"
            || *line == "Select Model and Effort"
            || line.starts_with("Select Reasoning Level for ")
            || *line == "Advanced Reasoning"
            || *line == "Apply reasoning change"
    });
    let Some(title) = title else {
        if let Some(failure) = walk.failure.take() {
            return Step::Fail(failure);
        }
        if walk.submitted || walk.before.is_none() {
            let Selection {model,effort}=goal;
            let expected = match effort {
                Some(effort) => format!("{model} {effort}"),
                None => model.clone(),
            };
            let reported = lines
                .iter()
                .rev()
                .find_map(|line| line.split_once("Model changed to ").map(|(_, value)| value))
                .is_some_and(|line| {
                    line.split(" for ").next().unwrap_or(line) == expected
                        && walk.before.as_ref().is_none_or(|before| {
                            screen.text.matches(line).count() > before.matches(line).count()
                        })
                });
            let label = walk
                .labels
                .iter()
                .find(|(id, _)| id == model)
                .map_or(model, |(_, label)| label);
            // Plan-only overrides update the footer without a history notice.
            let scoped = walk.submitted
                && walk.decision.is_some()
                && effort.as_ref().is_some_and(|effort| {
                    lines
                        .iter()
                        .any(|line| plain(line).starts_with(&plain(&format!("{label} {effort} ·"))))
                });
            if reported || scoped {
                return Step::Done(Menu {
                    fast: None,
                    default: None,
                    result: None,
                    choices: Vec::new(),
                    current: Some(model.clone()),
                });
            }
        }
        return if walk.before.is_some() && !opening {Step::Wait} else {
                walk.before = Some(screen.text.clone());
                Step::Keys(vec![Input::Paste("/model".into()), Input::Key(Key::Enter)])
        };
    };
    // A failed walk closes what it opened, level by level, before it reports.
    if walk.failure.is_some() {
        return Step::Keys(vec![Input::Key(Key::Escape)]);
    }
    walk.before.get_or_insert_with(|| screen.text.clone());
    if !lines[title + 1..].iter().any(|line| {
        line.contains("esc to go back")
            || line.starts_with("enter ") && line.ends_with(" · esc back")
    }) {
        return Step::Wait;
    }
    let mut choices = Vec::new();
    let mut current = None;
    for raw in screen.text.lines().skip(title + 1).take(160) {
        let Some((selected, value)) = choice(raw) else {
            continue;
        };
        let end = value
            .char_indices()
            .find_map(|(index, character)| {
                (character.is_whitespace()
                    && value[index..]
                        .chars()
                        .nth(1)
                        .is_some_and(char::is_whitespace))
                .then_some(index)
            })
            .unwrap_or(value.len());
        let label = value[..end]
            .replace(" (current)", "")
            .replace(" (default)", "");
        if label.is_empty()
            || label.chars().count() >= 150
            || choices.iter().any(|choice: &Choice| choice.id == label)
        {
            return Step::Fail(failure("menu", "Invalid Codex model choices."));
        }
        if selected {
            current = Some(label.clone());
        }
        choices.push(Choice {
            id: label.clone(),
            label,
            detail: Some(value[end..].trim().into()),
        });
    }
    if choices.is_empty() || choices.len() > 100 || current.is_none() {
        return Step::Wait;
    }
    let menu = Menu {
        fast: None,
        default: None,
        choices,
        current,
        result: None,
    };
    if lines[title] == "Apply reasoning change" {
        let interaction = Interaction {
            key: None,
            id: format!("menu:{}", binding.session),
            turn: None,
            record: None,
            approval: false,
            blocking: true,
            questions: vec![Question {
                id: "scope".into(),
                header: lines[title].into(),
                text: lines[title].into(),
                options: menu.choices.clone(),
                secret: false,
                multiple: false,
                custom: false,
                content: Vec::new(),
            }],
        };
        let Some(target) = walk.decision else {
            walk.submitted = false;
            walk.scope = Some(interaction.clone());
            return Step::Ask(interaction);
        };
        if walk.scope.as_ref() != Some(&interaction) {
            return Step::Fail(failure("question", "The model confirmation changed."));
        }
        if walk.submitted {
            return Step::Wait;
        }
        let selected = menu
            .choices
            .iter()
            .position(|choice| Some(&choice.id) == menu.current.as_ref())
            .unwrap();
        let key = match target.cmp(&selected) {
            std::cmp::Ordering::Equal => {
                walk.submitted = true;
                Key::Enter
            }
            std::cmp::Ordering::Greater => Key::Down,
            std::cmp::Ordering::Less => Key::Up,
        };
        return Step::Keys(vec![Input::Key(key)]);
    }
    {
            let Selection{model,effort}=goal;
            let reasoning = lines[title].starts_with("Select Reasoning")
                || lines[title] == "Advanced Reasoning";
            let desired = if reasoning {effort.as_deref().unwrap_or("medium")}else{model};
            let label = walk
                .labels
                .iter()
                .find(|(id, _)| id == desired)
                .map(|(_, label)| label);
            let target = menu
                .choices
                .iter()
                .position(|choice| {
                    plain(&choice.id) == plain(desired)
                        || label.is_some_and(|label| plain(&choice.id) == plain(label))
                        || desired == "xhigh" && choice.id == "Extra high"
                })
                .or_else(|| {
                    menu.choices.iter().position(|choice| {
                        if reasoning {
                            choice.id.starts_with("More reasoning")
                        } else {
                            choice.id == "All models"
                        }
                    })
                });
            let selected = menu
                .choices
                .iter()
                .position(|choice| Some(&choice.id) == menu.current.as_ref())
                .unwrap();
            let Some(target) = target else {
                // A list taller than its window marks more below with an arrow; only a row on screen can be chosen.
                if lines[title + 1..].iter().any(|line| line.starts_with('↓')) {
                    return Step::Keys(vec![Input::Key(Key::Down)]);
                }
                walk.failure = Some(failure("menu", "The selected Codex option is unavailable."));
                return Step::Keys(vec![Input::Key(Key::Escape)]);
            };
            let key = match target.cmp(&selected) {
                std::cmp::Ordering::Equal => {
                    if menu.choices[target].id != "All models"
                        && !menu.choices[target].id.starts_with("More reasoning")
                    {
                        walk.submitted = true;
                    }
                    Key::Enter
                }
                std::cmp::Ordering::Greater => Key::Down,
                std::cmp::Ordering::Less => Key::Up,
            };
            Step::Keys(vec![Input::Key(key)])
        }
}

#[derive(Clone)]
enum Editor { Ask, Open(String), End(String), Clear(String), Type(String), Confirm(String) }

/// A terminal report belongs to this send, never to an older copy on screen.
pub struct Reading {
    text: String,
    title: &'static str,
    before: Option<String>,
    connected: Option<bool>,
    status: bool,
    editor: Option<Editor>,
    original: Option<String>,
    /// Codex 0.178's /status panel: the rows read on its tabs so far, the screen the last tab key left, and the
    /// status they made once complete (read after Escape closed the panel).
    fields: Vec<(String, String)>,
    tab: Option<String>,
    presses: u8,
    reported: Option<Status>,
}

impl Reading {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let title = match text {
            "/status" => "Session status",
            "/fork" => "Conversation forked",
            "/clear" | "/new" => "New conversation",
            "/plan" => "Plan mode",
            "/fast" => "Fast mode",
            "/pwd" => "Working directory",
            "/ps" => "Background terminals",
            "/mcp" => "MCP tools",
            "/goal" | "/goal edit" | "/goal clear" => "Goal",
            "/recap" => "Recap",
            "/rename" => "Conversation renamed",
            text if text.starts_with("/rename ") => "Conversation renamed",
            _ => return None,
        };
        Some(Self {
            text: text.into(),
            title,
            before: None,
            connected: None,
            status: false,
            editor: (text == "/goal edit").then_some(Editor::Ask),
            original: None,
            fields: Vec::new(),
            tab: None,
            presses: 0,
            reported: None,
        })
    }

    /// Clearing has no rollout event; only the newly printed native result proves it (0.1.9
    /// helper/harnesses/codex/src/harness.rs menu()).
    pub fn clears(&self) -> bool { self.text == "/goal clear" }

    /// The status Codex 0.178's panel gave before it was closed (older versions leave theirs on screen).
    pub fn reported(&self) -> Option<&Status> { self.reported.as_ref() }

    /// A command that leaves the TUI in another conversation.
    pub fn replacement(&self) -> bool { matches!(self.text.as_str(), "/fork" | "/clear" | "/new") }

    pub fn replaces(&self) -> bool { self.replacement() && self.before.is_some() }

    pub fn answer(&mut self, answers: &[(String, Answer)]) -> Result<(), Error> {
        let [(key, Answer::Text(text))] = answers else {
            return Err(failure("question", "Enter a conversation name."));
        };
        let text = text.trim();
        if self.text == "/goal edit" && matches!(self.editor, Some(Editor::Ask)) {
            if key != "goal" || text.is_empty() || text.chars().count() > 4000 || text.chars().any(char::is_control) {
                return Err(failure("question", "Enter a single-line goal objective."));
            }
            self.editor = Some(Editor::Open(text.to_owned()));
            return Ok(());
        }
        if self.text != "/rename"
            || key != "rename"
            || text.is_empty()
            || text.chars().count() > 4000
            || text.chars().any(char::is_control)
        {
            return Err(failure("question", "Enter a valid conversation name."));
        }
        self.text = format!("/rename {text}");
        Ok(())
    }

    pub fn step(&mut self, binding: &Binding, screen: &Screen, goal: Option<&messages::api::ChatGoal>, session: Option<&str>) -> Step {
        // A native replacement moves the channel before its rendered result arrives.
        let connected = *self.connected.get_or_insert(session.is_some());
        if let Some(editor) = self.editor.clone() {
            let objective = goal.map(|goal|goal.objective.clone());
            return match editor {
                Editor::Ask => {
                    let Some(objective) = objective else { return Step::Fail(failure("goal", "No goal to edit.")); };
                    self.original = Some(objective);
                    Step::Ask(Interaction {
                        key: None, id: format!("command:{}", binding.session), turn: None, record: None,
                        approval: false, blocking: true,
                        questions: vec![Question { id: "goal".into(), header: "Edit goal".into(),
                            text: "Goal objective".into(), custom: true, secret: false, multiple: false,
                            options: Vec::new(), content: Vec::new() }],
                    })
                }
                Editor::Open(value) => {
                    self.editor = Some(Editor::End(value));
                    Step::Keys(vec![Input::Paste("/goal edit".into()), Input::Key(Key::Enter)])
                }
                Editor::End(value) | Editor::Clear(value) => {
                    let Some(current) = self::editor(&screen.text) else { return Step::Wait; };
                    if Some(&current) != self.original.as_ref() {
                        return Step::Fail(failure("goal", "The goal editor changed. Continue in Terminal."));
                    }
                    let end = matches!(self.editor, Some(Editor::End(_)));
                    self.editor = Some(if end { Editor::Clear(value) } else { Editor::Type(value) });
                    Step::Keys(vec![Input::Raw(if end { b"\x1b[F".to_vec() } else { vec![0x15] })])
                }
                Editor::Type(value) => {
                    if self::editor(&screen.text).as_deref() != Some("") { return Step::Wait; }
                    self.editor = Some(Editor::Confirm(value.clone()));
                    Step::Keys(vec![Input::Paste(value), Input::Key(Key::Enter)])
                }
                Editor::Confirm(value) if objective.as_deref() == Some(value.as_str()) => Step::Done(Menu {
                    result: Some((self.title.into(), value)), ..Menu::default()
                }),
                Editor::Confirm(_) => Step::Wait,
            };
        }
        if self.text == "/rename" {
            return Step::Ask(Interaction {
                key: None,
                id: format!("command:{}", binding.session),
                turn: None,
                record: None,
                approval: false,
                blocking: true,
                questions: vec![Question {
                    id: "rename".into(),
                    header: "Rename conversation".into(),
                    text: "Conversation name".into(),
                    custom: true,
                    secret: false,
                    multiple: false,
                    options: Vec::new(),
                    content: Vec::new(),
                }],
            });
        }
        let Some(before) = &self.before else {
            self.before = Some(screen.text.clone());
            return Step::Keys(vec![
                Input::Paste(self.text.clone()),
                Input::Key(Key::Enter),
            ]);
        };
        // A closed /status panel leaves the screen as it was before the command: what it reported is the change.
        if screen.text == *before && self.reported.is_none() {
            return Step::Wait;
        }
        // Codex 0.178 shows /status as a tabbed panel: read each tab (→), then close it (Escape) before the
        // result is taken, so nothing is left open over the composer.
        if let Some(rows) = self::panel(&screen.text) {
            if self.reported.is_some() || self.tab.as_deref() == Some(screen.text.as_str()) {
                return Step::Wait;
            }
            for (key, value) in rows {
                if !self.fields.iter().any(|(name, _)| *name == key) { self.fields.push((key, value)); }
            }
            if let Some(status) = self::gathered(&self.fields) {
                self.reported = Some(status);
                return Step::Keys(vec![Input::Key(Key::Escape)]);
            }
            // Three tabs: two moves reach the last; more means the panel is not the one this reads.
            if self.presses >= 3 {
                return Step::Fail(failure("status", "Codex's status panel changed. Check Terminal."));
            }
            self.presses += 1;
            self.tab = Some(screen.text.clone());
            return Step::Keys(vec![Input::Key(Key::Right)]);
        }
        if (self.text.starts_with("/rename ") || self.text == "/plan") && !self.status {
            self.status = true;
            return Step::Keys(vec![Input::Paste("/status".into()), Input::Key(Key::Enter)]);
        }
        if self.replaces() && !connected && !self.status {
            let ready = if self.text == "/fork" { forked(before, &screen.text) }
                else { screen.text.lines().rev().map(str::trim).find_map(|line| line.strip_prefix('›'))
                    .is_some_and(|text| !text.trim().starts_with('/')) };
            if !ready { return Step::Wait; }
            self.status = true;
            return Step::Keys(vec![Input::Paste("/status".into()), Input::Key(Key::Enter)]);
        }
        let mut fast = None;
        let result = if self.replaces() {
            let confirmed = if connected {
                session.is_some_and(|session| session != binding.session)
                    && if self.text == "/fork" { forked(before, &screen.text) }
                    else { screen.text.lines().rev().map(str::trim).find_map(|line| line.strip_prefix('›'))
                        .is_some_and(|text| !text.trim().starts_with('/')) }
            } else { self.reported.clone().or_else(|| status(&screen.text)).is_some_and(|status| status.session != binding.session) };
            confirmed.then(|| if self.text == "/fork" {
                "Chat now follows the fork. Earlier messages stay in the original conversation.".into()
            } else { "Ready for a new message.".into() })
        } else { match self.text.as_str() {
            "/plan" => self.reported.clone().or_else(|| status(&screen.text))
                .filter(|status| status.session == binding.session && status.mode.as_deref() == Some("plan"))
                .map(|_| "Plan mode is on.".into()),
            "/status" => self.reported.clone().or_else(|| status(&screen.text))
                .filter(|status| binding.session.is_empty() || status.session == binding.session)
                .map(|status| status.text),
            text if text.starts_with("/rename ") => self.reported.clone().or_else(|| status(&screen.text))
                .filter(|status| {
                    (binding.session.is_empty() || status.session == binding.session)
                        && status.name.as_deref() == text.strip_prefix("/rename ")
                })
                .and_then(|status| status.name),
            "/fast" => screen.text.lines().rev().find_map(|line| {
                let line = line.trim();
                let previous = before
                    .lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| line.starts_with("• Service tier set to "));
                if previous == Some(line)
                    && screen.text.matches(line).count() <= before.matches(line).count()
                {
                    return None;
                }
                match line.strip_prefix("• Service tier set to ")? {
                    "priority" => { fast = Some(true); Some("Fast mode is on.".into()) },
                    "default" => { fast = Some(false); Some("Fast mode is off.".into()) },
                    _ => None,
                }
            }),
            text => report(text, before, &screen.text),
        }};
        match result {
            Some(text) => Step::Done(Menu {
                fast,
                result: Some((self.title.into(), text)),
                ..Menu::default()
            }),
            None => Step::Wait,
        }
    }
}


}

/// Native pending-input projection, ported from the Codex harness.
pub(super) mod queue {
pub fn input(text:&str,attachments:&[messages::api::ChatAttachment])->Vec<json::Json>{
    use json::Json;
    let text=super::super::super::attachments::fallback(text,attachments);
    let object=|pairs:Vec<(&str,Json)>|Json::Object(pairs.into_iter().map(|(k,v)|(k.into(),v)).collect());
    let mut input=Vec::new();if !text.trim().is_empty(){input.push(object(vec![("type",Json::Text("text".into())),("text",Json::Text(text)),("text_elements",Json::List(Vec::new()))]));}
    input.extend(attachments.iter().filter(|a|a.image).map(|a|object(vec![("type",Json::Text("localImage".into())),("path",Json::Text(std::str::from_utf8(&a.path).unwrap().into()))])));input
}
// Port of upstream Codex queue.rs row/page and control.rs snapshot/check.
use json::Json;
use messages::api::{ChatMode,ChatPreview,ChatPreviewAttachment,ChatPreviewText,ChatQueued};
use std::{collections::BTreeSet,io};
fn invalid()->io::Error {io::Error::other("queue: The agent returned an invalid native queue.")}
#[derive(Clone,Debug,PartialEq)]
pub struct Row {pub id:String,pub client:String,pub input:Json,pub preview:Vec<ChatPreview>,pub editable:bool}
impl Row {
    pub fn read(value:&Json)->io::Result<Self> {
        let id=value.get("id").and_then(Json::text).filter(|s|!s.is_empty()).ok_or_else(invalid)?;
        let client=value.get("clientUserMessageId").and_then(Json::text).ok_or_else(invalid)?;
        let input=value.get("input").ok_or_else(invalid)?;let values=input.list().filter(|v|!v.is_empty()).ok_or_else(invalid)?;
        if values.iter().any(|v|!matches!(v,Json::Object(_))){return Err(invalid())}
        let editable=values.iter().all(|v|v.get("type").and_then(Json::text)==Some("text")&&v.get("text").and_then(Json::text).is_some()
            &&v.get("text_elements").and_then(Json::list).is_none_or(|items|items.is_empty()));
        let preview=values.iter().map(|v|match v.get("text").and_then(Json::text){
            Some(text)=>ChatPreview::Text(ChatPreviewText{text:text.into()}),
            None=>ChatPreview::Attachment(ChatPreviewAttachment{kind:v.get("type").and_then(Json::text).unwrap_or("attachment").into()}),
        }).collect();
        Ok(Self{id:id.into(),client:client.into(),input:input.clone(),preview,editable})
    }
    pub fn queued(&self,mode:ChatMode,revision:u64)->ChatQueued {ChatQueued{id:self.id.clone(),mode,revision,preview:self.preview.clone(),editable:self.editable,..Default::default()}}
    pub fn resendable(&self)->bool {self.input.list().is_some_and(|items|items.iter().all(|v|match v.get("type").and_then(Json::text){
        Some("text")=>v.get("text_elements").and_then(Json::list).is_none_or(|items|items.is_empty()),
        Some("localImage")=>v.get("path").and_then(Json::text).is_some(),_=>false,
    }))}
}
#[derive(Default)]
pub struct Pages {pub rows:Vec<Row>,cursors:BTreeSet<String>}
impl Pages {
    pub fn feed(&mut self,value:&Json)->io::Result<Option<String>> {
        let values=value.get("data").and_then(Json::list).ok_or_else(invalid)?;
        if self.rows.len().saturating_add(values.len())>1000{return Err(invalid())}
        let rows=values.iter().map(Row::read).collect::<io::Result<Vec<_>>>()?;
        let cursor=match value.get("nextCursor"){None|Some(Json::Null)=>None,Some(Json::Text(cursor))=>Some(cursor.clone()),_=>return Err(invalid())};
        if cursor.as_ref().is_some_and(|v|!self.cursors.insert(v.clone())){return Err(invalid())}
        self.rows.extend(rows);Ok(cursor)
    }
}
#[derive(Default)]
pub struct Queue {pub rows:Vec<Row>,pub revision:u64,pub changes:u64}
impl Queue {
    pub fn set(&mut self,rows:Vec<Row>)->io::Result<bool> {
        if self.rows==rows{return Ok(false)}
        self.revision=self.revision.checked_add(1).ok_or_else(invalid)?;self.rows=rows;Ok(true)
    }
    pub fn check(&self,id:&str,revision:u64)->io::Result<&Row> {
        self.rows.iter().find(|row|self.revision==revision&&row.id==id).ok_or_else(||io::Error::other("stale: The queued message changed. Refresh the queue."))
    }
    pub fn queued(&self)->Vec<ChatQueued>{self.rows.iter().map(|row|row.queued(ChatMode::FOLLOW_UP,self.revision)).collect()}
}

}
