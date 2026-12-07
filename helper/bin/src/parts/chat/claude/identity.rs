//! Claude's process-owned native session registration, preserving the upstream identity policy.
use crate::process;
use codegen::json::Json;
use messages::api;
use std::{collections::BTreeSet,io,path::{Path,PathBuf}};

pub(in crate::parts::chat) struct Session {
    pub pane:u16,pub owner:api::SshProcess,pub process:api::SshProcess,
    pub registry:PathBuf,pub registration:Registration,
}
pub(in crate::parts::chat) struct Registration {
    pub session:String,pub directory:PathBuf,pub transcript:PathBuf,
    pub status:String,pub waiting:Option<String>,pub name:Option<String>,pub version:Option<String>,
    pub started_ms:Option<u64>,
}

pub(super) fn matches(process:&api::SshProcess)->bool {
    let path=Path::new(&process.executable);
    path.file_name().is_some_and(|n|n=="claude"||n=="claude.exe")||path.parent().is_some_and(|p|p.file_name().is_some_and(|n|n=="versions")&&p.parent().and_then(Path::file_name).is_some_and(|n|n=="claude"))
}
pub(super) fn interactive(arguments:&[String])->bool {
    !arguments.is_empty()&&!Path::new(&arguments[0]).file_name().is_some_and(|n|n=="rg")&&crate::launch::configures("claude",&arguments[1..])
}

pub(super) fn decode(bytes:&[u8],facts:&[u8],process:&api::SshProcess,home:&Path,remote:bool)->io::Result<Registration> {
    let invalid=||io::Error::from(io::ErrorKind::InvalidData);
    if bytes.len()>65_536{return Err(invalid())}
    let (_,domain,label,birth)=process::registration::read(facts,process)?;
    let root=super::super::json::read_with(bytes,512)?;
    let Json::Object(fields)=&root else{return Err(invalid())};
    let local=!remote&&domain=="darwin";
    if !local {
        let known=["pid","kind","pidDomain","procStart","sessionId","cwd","startedAt","version","status","name","nameSource"];
        let mut keys=BTreeSet::new();
        for (key,value) in fields {
            if known.contains(&key.as_str())&&!keys.insert(key){return Err(invalid())}
            if ["version","status","name","nameSource"].contains(&key.as_str())&&!matches!(value,Json::Text(_)|Json::Null){return Err(invalid())}
        }
    }
    let get=|key:&str|{if local {fields.iter().rev().find(|(name,_)|name==key)}else{fields.iter().find(|(name,_)|name==key)}.map(|(_,value)|value)};
    let text=|key| get(key).and_then(Json::text);
    let number=|value:&Json|match value{Json::Number(value)=>Some(*value as f64),Json::Decimal(value)=>value.parse::<f64>().ok(),Json::Bool(value) if local=>Some(u8::from(*value) as f64),_=>None};
    let pid=get("pid").and_then(|value|if local {number(value).filter(|n|n.is_finite()&&n.fract()==0.0).map(|n|n as i64)}else{value.number()});
    let session=text("sessionId").filter(|s|super::super::hooks::uuid(s)).ok_or_else(invalid)?;
    let cwd=text("cwd").filter(|s|s.starts_with('/')&&(local||s.len()<=4096)).ok_or_else(invalid)?;
    let started=get("startedAt").and_then(|value|match value{Json::Number(value)=>Some(*value as f64),Json::Decimal(value)=>value.parse::<f64>().ok(),_=>None}).ok_or_else(invalid)?/1000.0;
    let birth=if local{process.seconds as f64}else{birth};
    let tolerance=if domain.starts_with("linux:"){1.0}else{0.0};
    if pid!=Some(process.pid.into())||text("kind")!=Some("interactive")||text("pidDomain")!=Some(domain.as_str())
        ||text("procStart").is_none_or(|s|s.split_whitespace().ne(label.split_whitespace()))
        ||!started.is_finite()||started<0.0||started<birth-tolerance||started>=birth+30.0{return Err(invalid())}
    let name=cwd.encode_utf16().map(|c|if c<128&&(c as u8).is_ascii_alphanumeric(){char::from(c as u8)}else{'-'}).collect::<String>();
    let project=if name.len()<=200{name}else{
        let hash=cwd.encode_utf16().fold(0i32,|h,c|h.wrapping_mul(31).wrapping_add(c.into()));
        let digits=std::iter::successors(Some(i64::from(hash).unsigned_abs()),|n|(*n>=36).then_some(n/36)).map(|n|char::from(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n%36) as usize])).collect::<String>();
        format!("{}-{}",&name[..200],digits.chars().rev().collect::<String>())
    };
    let status=match text("status").unwrap_or("unknown"){"shell"=>"idle",status=>status}.to_owned();
    Ok(Registration{session:session.into(),directory:cwd.into(),transcript:home.join("projects").join(project).join(format!("{session}.jsonl")),status,
        waiting:text("waitingFor").filter(|_|text("status")==Some("waiting")).map(str::to_owned),
        name:text("name").filter(|_|text("nameSource")!=Some("derived")).map(str::to_owned),version:text("version").map(str::to_owned),started_ms:Some((started*1000.0) as u64)})
}

pub(super) use crate::process::registration::metadata;
