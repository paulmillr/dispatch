//! Claude's native hook/control JSON at the external edge. Only generated questions/answers cross the helper link.
use codegen::json::Json;
use messages::api::{ChatAnswer, ChatChoice, ChatContent, ChatContentCode, ChatInteraction, ChatQuestion, ChatReply};
use std::collections::BTreeMap;

#[path = "grapheme.rs"]
mod grapheme;

pub struct Request {
    pub interaction: ChatInteraction,
    pub session: Option<String>,
    doc: Json,
    side: bool,
}

pub const SESSION: &str = "Session";

fn text<'a>(value: &'a Json, key: &str) -> Option<&'a str> { value.get(key)?.text() }
fn object(value: &Json) -> Result<&[(String, Json)], String> {
    match value { Json::Object(fields) => Ok(fields), _ => Err("expected an object".into()) }
}
fn field<'a>(value: &'a Json, key: &str) -> Result<&'a Json, String> {
    let value = value.get(key).ok_or_else(|| format!("missing {key}"))?;
    object(value)?;
    Ok(value)
}
fn string(value: &Json, key: &str, limit: usize, empty: bool) -> Result<String, String> {
    text(value, key).filter(|value| value.len() <= limit && !value.contains('\0') && (empty || !value.trim().is_empty()))
        .map(str::to_owned).ok_or_else(|| format!("invalid {key}"))
}
pub fn uuid(value: &str) -> bool {
    let pattern = b"00000000-0000-0000-0000-000000000000";
    value.len() == pattern.len() && value.bytes().zip(pattern).all(|(byte, part)|
        if *part == b'-' { byte == b'-' } else { byte.is_ascii_hexdigit() })
}
fn printable(value: &Json) -> String { value.write_pretty(true) }

fn session_rules(root: &Json) -> Vec<&Json> {
    root.get("permission_suggestions").and_then(Json::list).into_iter().flatten().filter(|suggestion| {
        text(suggestion, "type") == Some("addRules") && text(suggestion, "behavior") == Some("allow") &&
            suggestion.get("rules").and_then(Json::list).is_some_and(|rules| !rules.is_empty() && rules.iter().all(|rule|
                text(rule, "toolName").is_some_and(|name| !name.is_empty() && name.len() <= 256) &&
                rule.get("ruleContent").is_none_or(|value| value.text().is_some_and(|text| text.len() <= 4096))))
    }).take(8).collect()
}
fn describe(suggestions: &[&Json]) -> String {
    suggestions.iter().filter_map(|suggestion| suggestion.get("rules").and_then(Json::list)).flatten().map(|rule|
        match text(rule, "ruleContent") {
            Some(content) => format!("{}({content})", text(rule, "toolName").unwrap_or_default()),
            None => text(rule, "toolName").unwrap_or_default().to_owned(),
        }).collect::<Vec<_>>().join(", ")
}

impl Request {
    pub fn new(doc: Json) -> Result<Self, String> {
        let root = &doc;
        let side = text(root, "type") == Some("control_request");
        let (request, input, id, session) = if side {
            let request = field(root, "request")?;
            if text(request, "subtype") != Some("can_use_tool") { return Err("unsupported Claude control request".into()) }
            (request, field(request, "input")?, string(root, "request_id", 4096, false)?, None)
        } else {
            let session = string(root, "session_id", 36, false)?;
            if !uuid(&session) || root.get("agent_id").is_some() || root.get("agent_type").is_some() ||
                !["PermissionRequest", "PreToolUse"].contains(&text(root, "hook_event_name").unwrap_or("")) {
                return Err("invalid Claude permission hook".into());
            }
            let input = field(root, "tool_input")?;
            let id = match text(root, "tool_use_id") {
                Some(call) => call.to_owned(),
                None => format!("{}\n{}", string(root, "tool_name", 4096, false)?, printable(input)),
            };
            (root, input, format!("{session}:{id}"), Some(session))
        };
        let tool = string(request, "tool_name", 4096, false)?;
        let questions = tool == "AskUserQuestion" && (side || text(root, "hook_event_name") == Some("PreToolUse"));
        let mut rows: Vec<ChatQuestion> = Vec::new();
        if questions {
            if input.write().len() > 65_536 || object(input)?.iter().any(|(key, _)|
                !["questions", "answers", "annotations", "metadata"].contains(&key.as_str())) {
                return Err("invalid question input".into());
            }
            for key in ["answers", "annotations"] {
                if let Some(value) = input.get(key) && !object(value)?.is_empty() { return Err(format!("invalid {key}")); }
            }
            if let Some(value) = input.get("metadata") && !object(value)?.iter().all(|(key, value)|
                key == "source" && value.text().is_some_and(|text| text.len() <= 1024)) {
                return Err("invalid metadata".into());
            }
            for question in input.get("questions").and_then(Json::list).ok_or("missing questions")? {
                let title = string(question, "question", 4096, false)?;
                let header = string(question, "header", 128, false)?;
                let mut options: Vec<ChatChoice> = Vec::new();
                for option in question.get("options").and_then(Json::list).ok_or("missing options")? {
                    let label = string(option, "label", 512, false)?;
                    let description = option.get("description").map(|_| string(option, "description", 4096, true)).transpose()?;
                    let preview = option.get("preview").map(|_| string(option, "preview", 16384, true)).transpose()?;
                    if options.iter().any(|option| option.label == label) { return Err("duplicate option".into()) }
                    options.push(ChatChoice { id: label.clone(), label, detail: match (description, preview) {
                        (Some(a), Some(b)) => Some(a + "\n\n" + &b), (a, b) => a.or(b),
                    } });
                }
                if !(2..=4).contains(&options.len()) || rows.iter().any(|row| row.id == title) { return Err("invalid question choices".into()) }
                let multiple = match question.get("multiSelect") {
                    None => false, Some(Json::Bool(value)) => *value, _ => return Err("invalid multiSelect".into()),
                };
                rows.push(ChatQuestion { content: Vec::new(), id: title.clone(), header, text: title,
                    secret: false, options, multiple, custom: true });
            }
            if !(1..=4).contains(&rows.len()) { return Err("invalid question count".into()) }
        } else {
            if !side && text(root, "hook_event_name") != Some("PermissionRequest") { return Err("unrecognized permission hook".into()) }
            let display = printable(if side { request } else { input });
            if side && (display.is_empty() || grapheme::count(&display) > 32_768) {
                return Err("side permission request is too large to display".into());
            }
            let operation = if side { display } else { format!("{tool}\n{display}") };
            let mut options = ["Allow", "Deny", "Terminal"].map(|value|
                ChatChoice { id: value.into(), label: value.into(), detail: None }).to_vec();
            let rules = if side { Vec::new() } else { session_rules(root) };
            if !rules.is_empty() {
                options.push(ChatChoice { id: SESSION.into(), label: "This session".into(),
                    detail: Some(format!("Allow {} until Claude exits", describe(&rules))) });
            }
            rows.push(ChatQuestion { content: vec![ChatContent::Code(ChatContentCode { language: "json".into(), text: operation.clone() })],
                id: "approval".into(), header: tool, text: operation, secret: false, options, multiple: false, custom: false });
        }
        Ok(Self { interaction: ChatInteraction { key: None, turn: None,
            record: text(request, "tool_use_id").map(|call| format!("tool-{call}")), id, approval: !questions,
            blocking: true, questions: rows }, session, doc, side })
    }

    pub fn answer(&self, answers: Vec<ChatAnswer>) -> Result<Vec<u8>, String> {
        let root = &self.doc;
        let input = if self.side { field(field(root, "request")?, "input")? } else { field(root, "tool_input")? };
        let denied = answers.iter().any(|answer| answer.reply == ChatReply::Skip);
        let mut values = BTreeMap::new();
        for answer in &answers {
            let question = self.interaction.questions.iter().find(|question| question.id == answer.question).ok_or("invalid question id")?;
            let value = match &answer.reply {
                ChatReply::Text(value) => value.text.clone(),
                ChatReply::Options(value) => {
                    if value.indices.iter().any(|index| usize::from(*index) >= question.options.len()) || !question.multiple && value.indices.len() != 1 {
                        return Err("invalid answer choices".into());
                    }
                    question.options.iter().enumerate().filter(|(index, _)| value.indices.iter().any(|value| usize::from(*value) == *index))
                        .map(|(_, option)| option.label.as_str()).collect::<Vec<_>>().join(", ")
                }
                ChatReply::Skip => String::new(),
                ChatReply::Unknown(..) => return Err("unsupported answer kind".into()),
            };
            if !denied && (value.trim().is_empty() || value.len() > 8192 || value.contains('\0')) || values.insert(answer.question.clone(), value).is_some() {
                return Err("invalid answer".into());
            }
        }
        if values.len() != self.interaction.questions.len() && !denied { return Err("answer every question".into()) }
        let approval = self.interaction.approval;
        let action = if approval {
            match values.get("approval").map(String::as_str) {
                Some("Allow") => "allow", Some("This session") if !self.side => "session", Some("Deny") => "deny",
                Some("Terminal") => "terminal", _ if denied => "terminal", _ => return Err("invalid approval".into()),
            }
        } else if denied { "deny" } else { "allow" };
        if action == "terminal" && !self.side { return Ok(b"{}".to_vec()) }
        let mut updated: Vec<_> = object(input)?.iter().filter(|(key, _)| key != "answers").cloned().collect();
        if !approval { updated.push(("answers".into(), Json::Object(values.into_iter().map(|(key, value)| (key, Json::Text(value))).collect()))); }
        let reason = if approval { "Permission denied." } else { "The user skipped these questions." };
        let decision = if self.side {
            Json::Object(vec![("behavior".into(), Json::Text(if action == "allow" { "allow" } else { "deny" }.into())),
                if action == "allow" { ("updatedInput".into(), Json::Object(updated)) } else { ("message".into(), Json::Text(reason.into())) }])
        } else if action == "session" {
            let rules = session_rules(root).into_iter().filter_map(|suggestion| suggestion.get("rules")).map(|rules|
                Json::Object(vec![("type".into(), Json::Text("addRules".into())), ("rules".into(), rules.clone()),
                    ("behavior".into(), Json::Text("allow".into())), ("destination".into(), Json::Text("session".into()))])).collect();
            Json::Object(vec![("behavior".into(), Json::Text("allow".into())), ("updatedPermissions".into(), Json::List(rules))])
        } else if approval {
            Json::Object(vec![("behavior".into(), Json::Text(action.into()))])
        } else {
            Json::Object(vec![("hookEventName".into(), Json::Text("PreToolUse".into())), ("permissionDecision".into(), Json::Text(action.into())),
                if denied { ("permissionDecisionReason".into(), Json::Text(reason.into())) } else { ("updatedInput".into(), Json::Object(updated)) }])
        };
        let reply = if self.side {
            Json::Object(vec![("type".into(), Json::Text("control_response".into())), ("response".into(), Json::Object(vec![
                ("subtype".into(), Json::Text("success".into())), ("request_id".into(), Json::Text(text(root, "request_id").unwrap().into())),
                ("response".into(), decision)]))])
        } else {
            Json::Object(vec![("hookSpecificOutput".into(), if approval {
                Json::Object(vec![("hookEventName".into(), Json::Text("PermissionRequest".into())), ("decision".into(), decision)])
            } else { decision })])
        };
        Ok(reply.write().into_bytes())
    }
}

/// Parsed external hook context. Only `event` and typed context fields cross C2;
/// the original external document stays here to reconstruct the native answer.
pub struct Submission {
    pub event: messages::api::ChatHook,
    pub conversation: Option<String>,
    pub directory: Option<Vec<u8>>,
    pub transcript: Option<Vec<u8>>,
    pub agent: Option<u32>,
    request: Option<Request>,
}

impl Submission {
    pub fn answer(&self, answers: Option<Vec<ChatAnswer>>) -> Result<Vec<u8>, String> {
        match (&self.request, answers) {
            (Some(request), Some(answers)) => request.answer(answers),
            (Some(_), None) => Ok(b"{}".to_vec()),
            (None, _) => Ok(Vec::new()),
        }
    }
}

pub fn read(doc: Json, harness:&str) -> Result<Submission, String> {
    use messages::api::{ChatHook, ChatHookKind as K, ChatHookObserved, ChatHookQuestion};
    if harness=="agy" {
        let kind=match text(&doc,"hookEventName") {
            Some("SessionStart")=>K::SessionStart,Some("PreInvocation")=>K::UserPromptSubmit,Some("Stop")=>K::Stop,
            _=>return Err("unsupported native hook event".into()),
        };
        let session=text(&doc,"conversationId").filter(|session|uuid(session)).ok_or("invalid native hook session")?;
        return Ok(Submission{event:ChatHook::Observed(ChatHookObserved{kind,..Default::default()}),
            conversation:Some(session.into()),directory:None,transcript:None,agent:None,request:None})
    }
    if harness == "claude" && super::claude::limits::status_line(&doc) {
        // A chat.limits read's status line: its session and the windows only.
        let session = text(&doc,"session_id").filter(|session|uuid(session)).ok_or("invalid native hook session")?;
        let folder = doc.get("workspace").and_then(|workspace|text(workspace,"project_dir")).or_else(||text(&doc,"cwd"));
        return Ok(Submission {event:ChatHook::Limits(messages::api::ChatHookLimits{windows:super::claude::limits::windows(&doc)}),
            conversation:Some(session.into()),directory:folder.map(|folder|folder.as_bytes().to_vec()),transcript:None,agent:None,request:None})
    }
    let event = text(&doc,"hook_event_name").ok_or("missing native hook event")?;
    let kind = match event {
        "SessionStart" => K::SessionStart, "SessionEnd" => K::SessionEnd,
        "UserPromptSubmit" => K::UserPromptSubmit, "PreToolUse" => K::PreToolUse,
        "PostToolUse" => K::PostToolUse, "PermissionRequest" => K::PermissionRequest,
        "PreCompact" => K::PreCompact, "PostCompact" => K::PostCompact,
        "Stop" => K::Stop, "Interrupt" => K::Interrupt,
        "SubagentStart" => K::SubagentStart, "SubagentStop" => K::SubagentStop,
        _ => return Err("unsupported native hook event".into()),
    };
    if harness == "codex" && !matches!(kind, K::PermissionRequest | K::SubagentStart | K::SubagentStop) {
        return Err("unsupported native hook event".into());
    }
    let session = text(&doc,"session_id").filter(|session|uuid(session)).ok_or("invalid native hook session")?;
    let context = |key| -> Result<Option<String>,String> {
        match doc.get(key) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Text(value)) if !value.contains('\0') => Ok(Some(value.clone())),
            _ => Err(format!("invalid native hook {key}")),
        }
    };
    let conversation=Some(session.to_owned());
    let directory=context("cwd")?.map(String::into_bytes);
    let transcript=context("transcript_path")?.map(String::into_bytes);
    let agent=match doc.get("pid") {
        None | Some(Json::Null) => None,
        Some(value) => Some(value.number().and_then(|pid|u32::try_from(pid).ok())
            .filter(|pid|*pid>1).ok_or("invalid native hook process")?),
    };
    let question=event=="PermissionRequest" || event=="PreToolUse" && text(&doc,"tool_name")==Some("AskUserQuestion");
    let (event,request)=if question {
        let mut request=Request::new(doc.clone())?;
        if harness=="codex"&&request.interaction.approval {
            let turn=context("turn_id")?;let call=context("tool_use_id")?;
            request.interaction.key=Some(format!("{session}:{}:{}",turn.as_deref().unwrap_or(""),
                call.as_deref().unwrap_or(&request.interaction.questions[0].text)));
            request.interaction.turn=turn;
        }
        (ChatHook::Question(ChatHookQuestion {interaction:request.interaction.clone()}),Some(request))
    } else {
        (ChatHook::Observed(ChatHookObserved {kind,activity:context("tool_name")?,
            agent_id:context("agent_id")?,agent_type:context("agent_type")?}),None)
    };
    Ok(Submission {event,conversation,directory,transcript,agent,request})
}

/// Verify the actual interactive agent in the authenticated pane ancestry.
/// The executable/argument policies are the retained native Claude/Codex policies.
pub(crate) fn process(source:&messages::api::SshProcess,owner:&messages::api::SshProcess,
    harness:&str,declared:Option<&messages::api::SshProcess>,owners:&[(messages::api::SshProcess,messages::api::SshProcess)])->std::io::Result<messages::api::SshProcess> {
    use std::{io,path::Path};
    if !crate::process::descendant(source,owner)? {return Err(io::ErrorKind::PermissionDenied.into())}
    let mut pid=source.pid;
    let mut seen=std::collections::BTreeSet::new();
    loop {
        if !seen.insert(pid) {return Err(io::ErrorKind::InvalidData.into())}
        let sample=crate::process::snapshot(pid)?;
        let executable=Path::new(&sample.process.executable);
        if let Some((_,target))=owners.iter().find(|(process,_)|*process==sample.process) {
            if declared.is_some_and(|process|process!=&sample.process)||crate::process::identity(target.pid)?!=*target
                ||!crate::process::descendant(source,&sample.process)?||!crate::process::descendant(target,owner)? {
                return Err(io::ErrorKind::PermissionDenied.into())
            }
            return Ok(target.clone())
        }
        // A different Codex process cannot lend its parent's binding to this hook.
        if !owners.is_empty()&&executable.file_name().is_some_and(|name|name=="codex"){return Err(io::ErrorKind::PermissionDenied.into())}
        let arguments=crate::process::arguments(&sample.process)?;
        let known=match harness {
            "agy"=>executable.file_name().is_some_and(|name|name=="agy")&&!arguments.is_empty()&&crate::launch::configures("agy",&arguments[1..]),
            "claude"=>{
                let name=executable.file_name().is_some_and(|n|n=="claude"||n=="claude.exe");
                let version=executable.parent().is_some_and(|p|p.file_name().is_some_and(|n|n=="versions")
                    &&p.parent().and_then(Path::file_name).is_some_and(|n|n=="claude"));
                let flags=["-p","--print","--version","-v","--help","-h","--background","--bg"];
                let services=["auth","agents","attach","doctor","gateway","import","install","logs","mcp","plugin","plugins",
                    "project","respawn","rm","setup-token","stop","kill","ultrareview","update","upgrade"];
                (name||version)&&arguments.first().is_some_and(|a|!a.is_empty()&&!Path::new(a).file_name().is_some_and(|n|n=="rg"))
                    &&!arguments.iter().skip(1).any(|a|flags.contains(&a.as_str())||a.starts_with("--print="))
                    &&arguments.get(1).is_none_or(|a|!services.contains(&a.as_str()))
            }
            "codex"=>{
                let services=["exec","e","review","app-server","mcp-server","login","logout","debug","sandbox","completion","--version","-V","--help","-h"];
                executable.file_name().is_some_and(|n|n=="codex")&&!arguments.is_empty()
                    &&!arguments.iter().skip(1).any(|a|services.contains(&a.as_str()))
            }
            _=>false,
        };
        if known {
            if declared.is_some_and(|p|p!=&sample.process)||!crate::process::descendant(source,&sample.process)? {
                return Err(io::ErrorKind::PermissionDenied.into())
            }
            return Ok(sample.process)
        }
        if sample.process==*owner||sample.parent<=1 {return Err(io::ErrorKind::NotFound.into())}
        pid=sample.parent;
    }
}

#[cfg(test)]
#[path = "hooks.test.rs"]
mod tests;
