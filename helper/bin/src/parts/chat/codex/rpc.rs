//! Codex app-server request correlation. Native server requests never consume outgoing call IDs.
use codegen::json::Json;
use std::{collections::{BTreeMap, BTreeSet}, io};

fn valid(value:&Json)->bool {
    fn visit(value:&Json,depth:usize,keys:&mut usize)->bool {
        match value {
            Json::Object(fields)=>{
                if depth>64{return false}
                let mut seen=BTreeSet::new();
                fields.iter().all(|(key,value)|{
                    *keys+=1;*keys<=16_384&&seen.insert(key)&&visit(value,depth+1,keys)
                })
            }
            Json::List(values)=>depth<=64&&values.iter().all(|v|visit(v,depth+1,keys)),
            _=>true,
        }
    }
    visit(value,1,&mut 0)
        && matches!(value,Json::Object(_))
        && value.get("jsonrpc").is_none_or(|v|v.text()==Some("2.0"))
        && value.get("id").is_none_or(|v|matches!(v,Json::Number(_)|Json::Text(_)))
}

pub struct Pending { pub call: u64, pub deadline: u64 }
pub struct Reply { pub call: u64, pub value: Result<Json, Failure> }
pub struct Failure { pub code: Option<i64>, pub message: String }
pub enum Incoming {
    Reply(Reply),
    /// Full unchanged native request or notification, including unknown extension fields.
    Notice(Json),
}

#[derive(Default)]
pub struct Rpc {
    sequence: i64,
    pending: BTreeMap<i64, Pending>,
}
impl Rpc {
    /// The caller frames the returned document for its native stdio or websocket channel.
    /// A failed write must remove its call with cancel; the ID is never reused.
    pub fn request(&mut self, call: u64, method: &str, params: Json, now: u64, deadline: u64) -> io::Result<(i64, Vec<u8>)> {
        if deadline <= now { return Err(io::ErrorKind::TimedOut.into()) }
        if self.pending.len() >= 256 || self.sequence == i64::MAX { return Err(io::ErrorKind::OutOfMemory.into()) }
        if method.trim().is_empty() || method.len()>4096 || method.chars().any(char::is_control) { return Err(io::ErrorKind::InvalidInput.into()) }
        let id = self.sequence + 1;
        let value = Json::Object(vec![("id".into(),Json::Number(id)),("method".into(),Json::Text(method.into())),("params".into(),params)]);
        if !valid(&value) {return Err(io::ErrorKind::InvalidInput.into())}
        let bytes = value.write().into_bytes();
        if bytes.len() > 4_194_304 { return Err(io::ErrorKind::InvalidInput.into()) }
        self.sequence=id;
        self.pending.insert(id,Pending {call,deadline});
        Ok((id,bytes))
    }
    pub fn cancel(&mut self, id: i64) -> Option<Pending> { self.pending.remove(&id) }
    pub fn deadline(&self) -> Option<u64> { self.pending.values().map(|p|p.deadline).min() }
    pub fn expired(&mut self, now: u64) -> Vec<Pending> {
        let ids:Vec<_>=self.pending.iter().filter(|(_,p)|p.deadline<=now).map(|(id,_)|*id).collect();
        ids.into_iter().filter_map(|id|self.pending.remove(&id)).collect()
    }
    pub fn close(&mut self) -> Vec<Pending> { std::mem::take(&mut self.pending).into_values().collect() }
    pub fn receive(&mut self, value: Json) -> io::Result<Option<Incoming>> {
        if !matches!(value,Json::Object(_)) {return Err(io::ErrorKind::InvalidData.into())}
        if !valid(&value) { return Ok(None) }
        // A server request may reuse an outgoing numeric ID. Its method keeps it distinct from a response.
        if let Some(method)=value.get("method") {
            if method.text().is_none_or(|m|m.trim().is_empty()||m.len()>4096||m.chars().any(char::is_control))
                ||value.get("result").is_some()||value.get("error").is_some(){return Ok(None)}
            return Ok(Some(Incoming::Notice(value)))
        }
        let result = value.get("result");
        let error = value.get("error");
        if result.is_some()==error.is_some()||value.get("params").is_some() { return Ok(None) }
        if error.is_some_and(|e|e.get("code").and_then(Json::number).is_none()||e.get("message").and_then(Json::text).is_none()){return Ok(None)}
        let Some(id)=value.get("id").and_then(Json::number) else { return Ok(None) };
        let Some(pending)=self.pending.remove(&id) else { return Ok(None) };
        let value = match (result,error) {
            (Some(value),None) => Ok(value.clone()),
            (None,Some(error)) => Err(Failure {code:error.get("code").and_then(Json::number),
                message:error.get("message").and_then(Json::text).unwrap_or("The side request failed.").into()}),
            _ => unreachable!("one native response outcome"),
        };
        Ok(Some(Incoming::Reply(Reply {call:pending.call,value})))
    }
}

pub fn initialize(name: &str) -> Json {
    Json::Object(vec![("clientInfo".into(),Json::Object(vec![("name".into(),Json::Text(name.into())),("version".into(),Json::Text("1".into()))])),
        ("capabilities".into(),Json::Object(vec![("experimentalApi".into(),Json::Bool(true)),
            ("optOutNotificationMethods".into(),Json::List(vec![Json::Text("remoteControl/status/changed".into())]))]))])
}
