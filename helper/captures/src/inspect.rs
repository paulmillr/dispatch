#[cfg(feature = "reader")]
mod diff;
#[cfg(feature = "reader")]
mod store;
use super::{Event, Kind, Reader};
use super::mask::schema::{UNKNOWN, Unknown, Walks};
use messages::{api::{self, Envelope, Outcome, SCHEMA}, schema::Form, wire::Cursor};
use std::{collections::{BTreeMap, BTreeSet}, fmt::Debug, io::{self, Read, Write}};

include!(concat!(env!("OUT_DIR"), "/inspect.rs"));

fn annotated(mut text: String, audit: Option<Vec<Unknown>>, bytes: &[u8]) -> String {
    match audit {
        Some(unknown) => for value in unknown { text += &format!(" {value}"); },
        None => text += &format!(" [{UNKNOWN} {bytes:?}]"),
    }
    text
}

fn decoded(value: Option<impl Debug>, form: Option<Form>, bytes: &[u8], render: bool) -> String {
    value.map_or_else(|| if render { format!("{UNKNOWN} {bytes:?}") } else { UNKNOWN.into() }, |value| {
        annotated(if render { readable(&format!("{value:?}")) } else { String::new() },SCHEMA.audit(form,bytes),bytes)
    })
}

/// A decoded value's text with each byte list that is printable UTF-8 (a path, a JSON value of the app's I/O, a line)
/// shown as text, `b"..."`; other lists as they are.
fn readable(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    for _ in 0..text.len() {
        let Some(open) = rest.find('[') else { break };
        out += &rest[..open];
        rest = &rest[open..];
        let close = rest.find(']').unwrap_or(0);
        let bytes: Option<Vec<u8>> = (close > 1).then(|| rest[1..close].split(", ").map(|n| n.parse().ok()).collect()).flatten();
        match bytes.as_deref().and_then(|b| std::str::from_utf8(b).ok()).filter(|t| t.len() > 1 && t.chars().all(|c| !c.is_control() || c == '\n' || c == '\t')) {
            Some(text) => { out += &format!("b{text:?}"); rest = &rest[close + 1..]; }
            None => { out.push('['); rest = &rest[1..]; }
        }
    }
    out + rest
}

fn result<C: api::Call>(bytes: &[u8], render: bool) -> String where C::Result: Debug {
    let form = SCHEMA.commands.iter().find(|e|(e.0,e.1) == (C::PART,C::ID)).and_then(|e|e.3);
    decoded(C::read_result(bytes), form, bytes, render)
}

/// Legacy engine values have no decoder in the current protocol.
fn engine(bytes: &[u8], render: bool) -> String {
    if render { format!("unsupported legacy engine bytes {bytes:?}") } else { UNKNOWN.into() }
}

/// A part owns its record bytes. Unknown schemas stay visible, never decoded with a historical wire grammar.
fn plain(bytes: &[u8], render: bool) -> String {
    if bytes.is_empty() { return "()".into() }
    // Native tape values use this generated tree; SSH's typed exceptions are handled at their record boundary.
    if SCHEMA.audit(SCHEMA.form("system_value"),bytes).is_some_and(|unknown|unknown.is_empty()) {
        if let Some(value) = api::SystemValue::decode(bytes) {
            return decoded(Some(value),SCHEMA.form("system_value"),bytes,render);
        }
    }
    if !render { return String::new() }
    if let Ok(text) = std::str::from_utf8(bytes) {
        if text.chars().all(|c|!c.is_control() || c=='\n' || c=='\t') { return format!("b{text:?}") }
    }
    format!("opaque record bytes (schema unavailable) {bytes:?}")
}

pub fn name(id: (u16, u16)) -> String {
    command(id).map_or_else(|| format!("{}.{}", id.0, id.1), |c| c.0.into())
}

/// An envelope's kind and name, for a diagnostic that groups by them: `call pty.open`, `cancel`, `result`, `notify pty.state`.
pub fn label(envelope: &Envelope) -> String {
    match envelope {
        Envelope::Call(call) => format!("call {}", name((call.part, call.command))),
        Envelope::Notify(n) => format!("notify {}", notify((n.part, n.notify)).map_or_else(|| format!("{}.{}", n.part, n.notify), str::to_owned)),
        Envelope::Cancel(_) => "cancel".into(),
        Envelope::Result(_) => "result".into(),
        Envelope::Unknown(tag, _) => format!("envelope {tag}"),
    }
}

// Upstream capture's Matcher groups needles by their first byte. Grep keeps every overlapping needle.
struct Matcher { needles: Vec<Vec<u8>>, first: Vec<Vec<usize>> }
impl Matcher {
    fn new(needles: Vec<Vec<u8>>) -> Self {
        let mut first=vec![Vec::new();256];
        for (index,needle) in needles.iter().enumerate() {if let Some(byte)=needle.first(){first[*byte as usize].push(index);}}
        Self {needles,first}
    }
    fn find(&self, bytes: &[u8]) -> Vec<usize> {
        if self.needles.is_empty(){return Vec::new()}
        let mut found=vec![false;self.needles.len()];
        for (at,byte) in bytes.iter().enumerate() {
            for &index in &self.first[*byte as usize] {
                if !found[index]&&bytes[at..].starts_with(&self.needles[index]) {found[index]=true;}
            }
        }
        found.into_iter().enumerate().filter_map(|(index,found)|found.then_some(index)).collect()
    }
}

/// One state on one stream: stream, toward this side (in), route, part, object.
type StateKey = (String,bool,u64,u16,u32);

struct Calls {
    methods: BTreeMap<(String,bool,u64,u64),(u16,u16)>,
    models: BTreeMap<StateKey,state::Replica>,
    /// The root each state last announced.
    roots: BTreeMap<StateKey,Vec<u8>>,
    /// Roots the receiver acknowledged holding whole: a have-set naming that root with every chunk of its count held
    /// (state::Replica::have: its root is its tree's, the sender's only once complete). Its chunks may not all be in this
    /// capture: the receiver kept the ones it held before, which can have come over another carrier (a route a
    /// reconnect moved onto this link sends a changed state's changed chunks only).
    acknowledged: BTreeSet<(StateKey,Vec<u8>)>,
    /// A files read's state by its lease (stream, route, lease: the read's answer names both), and the states whose read
    /// was released: the reader is done with that read, and the sender stops streaming its state, which may then end
    /// before its last chunk (the reader had what it read from chunks it held already). Settled, as acknowledged ones.
    leases: BTreeMap<(String,u64,u64),StateKey>,
    released: BTreeSet<StateKey>,
    /// States this capture cannot complete, with the root each stopped at: incomplete unless the receiver acknowledged
    /// that root whole (`acknowledged`, settled at the capture's end).
    unsettled: Vec<(String,StateKey,Vec<u8>)>,
    versions: BTreeMap<(String,bool,u64,u16,u32),u64>,
    files: BTreeMap<(String,bool,u64,u16,u32),bool>,
    problems: BTreeSet<String>,
    /// States left incomplete: superseded by a newer root, ended or gone before their last chunk. A lossy link (a capture
    /// with a datagram stream: a UDP link) leaves them by design (the sender streams chunks without acks and a newer value
    /// overtakes an older one's), as does a process killed while it wrote (a cut capture); on any other they are problems.
    incomplete: BTreeSet<String>,
    matcher: Matcher,
    limit: usize,
    environment: BTreeMap<String,BTreeSet<String>>,
}

impl Calls {
    fn new() -> Self {Self {methods:BTreeMap::new(),models:BTreeMap::new(),roots:BTreeMap::new(),acknowledged:BTreeSet::new(),leases:BTreeMap::new(),released:BTreeSet::new(),unsettled:Vec::new(),versions:BTreeMap::new(),files:BTreeMap::new(),problems:BTreeSet::new(),incomplete:BTreeSet::new(),matcher:Matcher::new(Vec::new()),limit:crate::LIMIT,environment:BTreeMap::new()}}
    fn unsettle(&mut self, problem: String, key: &StateKey) {
        let root=self.roots.get(key).cloned().unwrap_or_default();
        self.unsettled.push((problem,key.clone(),root));
    }
    /// A have-set sent toward a state's sender (`direction`: this call's): its root, when every chunk of its count is
    /// held, is the receiver's acknowledgement that it holds that state whole.
    fn have(&mut self, stream: &str, direction: &str, route: u64, part: u16, form: Form, bytes: &[u8]) {
        let mut haves=Vec::new();
        let valid=SCHEMA.visit(form,bytes,&mut|event|{
            let messages::schema::Visit::Enter{form:Form::Named(index),bytes,body,..}=event else{return};
            if SCHEMA.names[index]!="state_have_params" {return}
            let bytes=if body{Some(bytes)}else{Cursor::new(bytes).bytes()};
            haves.push(bytes.and_then(api::StateHaveParams::decode));
        });
        if valid.is_none() {return}
        for have in haves {
            let Some(have)=have else {self.problems.insert("malformed embedded have-set".into());continue};
            let held=state::positions(&have.held).collect::<BTreeSet<_>>();
            let whole=usize::try_from(have.count).is_ok_and(|count|(0..count).all(|index|held.contains(&index)));
            if whole && !have.root.is_empty() {self.acknowledged.insert(((stream.to_owned(),direction!="in",route,part,have.object),have.root));}
        }
    }
    /// A call another carrier sent that a link's stream answers (`<link>.carried` `call`: route, number, part,
    /// command): its answer reads as that command's, as if the call had gone out on this stream.
    fn carried(&mut self, stream: &str, op: &str, bytes: &[u8]) -> io::Result<()> {
        let (Some(link), "call") = (stream.strip_suffix(".carried"), op) else {return Ok(())};
        let invalid=||io::Error::from(io::ErrorKind::InvalidData);
        let value=messages::value::read(bytes)?;
        let fields=messages::value::view(&value).array().ok_or_else(invalid)?.map(|v|v.unsigned().ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
        let [route,call,part,command]=fields[..] else {return Err(invalid())};
        self.methods.insert((link.to_owned(),false,route,call),(u16::try_from(part).map_err(|_|invalid())?,u16::try_from(command).map_err(|_|invalid())?));
        Ok(())
    }
    fn environment(&mut self, stream: &str, op: &str, bytes: &[u8]) -> io::Result<()> {
        use messages::value::{self,View};
        if bytes.is_empty() || !matches!(op,"start"|"daemon") || !matches!(crate::records::shape(stream,op,false),crate::records::Shape::Value) {return Ok(())}
        let invalid=||io::Error::from(io::ErrorKind::InvalidData);
        let value=value::read(bytes)?;
        let Some(environment)=value::view(&value).get("environment") else {return Ok(())};
        for entry in environment.array().ok_or_else(invalid)? {
            let mut pair=entry.array().ok_or_else(invalid)?;
            let name=pair.next().and_then(View::bytes).ok_or_else(invalid)?;
            let value=pair.next().ok_or_else(invalid)?;
            if pair.next().is_some() {return Err(invalid())}
            if value.is_null() {continue}
            let name=std::str::from_utf8(name).map_err(io::Error::other)?;
            let value=std::str::from_utf8(value.bytes().ok_or_else(invalid)?).map_err(io::Error::other)?;
            self.environment.entry(name.into()).or_default().insert(value.into());
        }
        Ok(())
    }
    fn matches(&self, model: &str, path: &str, bytes: &[u8]) -> Vec<String> {
        self.matcher.find(bytes).into_iter()
            .map(|index|format!(" field {model}.{path} needle={:?}",String::from_utf8_lossy(&self.matcher.needles[index]))).collect()
    }

    fn fields(&mut self, schema: &messages::schema::Schema, model: &str, form: Form, bytes: &[u8]) -> String {
        let mut path=Vec::new();let mut fields=BTreeSet::new();let mut count=0usize;
        let valid=schema.visit(form,bytes,&mut |event|match event {
            messages::schema::Visit::Enter{name,scalar,form,bytes,body,..}=>{
                path.push(name);count+=1;
                if matches!(form,Form::Atom(messages::schema::Atom::Bytes,_))&&!scalar.is_empty() {
                    let data=if body{Some(bytes)}else{Cursor::new(bytes).bytes()};
                    if let Some(data)=data {fields.extend(self.matches(model,&path.iter().filter(|s|!s.is_empty()).copied().collect::<Vec<_>>().join("."),data));}
                }
            },messages::schema::Visit::Leave=>{path.pop();},
        });
        if valid.is_none(){self.problems.insert(format!("{model} failed generated schema decoding"));}
        format!(" fields={count}{}",fields.into_iter().collect::<String>())
    }

    fn state(&mut self, stream: &str, direction: &str, route:u64, part:u16, method:&str, form:Form, bytes:&[u8]) -> String {
        use state::Object;
        let mut pieces=Vec::new();
        let valid=SCHEMA.visit(form,bytes,&mut|event|{
            let messages::schema::Visit::Enter{form:Form::Named(index),bytes,body,..}=event else{return};
            let bytes=if body{Some(bytes)}else{Cursor::new(bytes).bytes()};
            let piece=match SCHEMA.names[index]{
                "state_root"=>bytes.and_then(api::StateRoot::decode).map(state::Notify::Root),
                "state_chunk"=>bytes.and_then(api::StateChunk::decode).map(state::Notify::Chunk),
                "state_hashes"=>bytes.and_then(api::StateHashes::decode).map(state::Notify::Hashes),
                "state_gone"=>bytes.and_then(api::StateGone::decode).map(state::Notify::Gone),
                _=>return,
            };
            if let Some(piece)=piece{pieces.push(piece)}else{self.problems.insert("malformed embedded state".into());}
        });
        if valid.is_none(){self.problems.insert("state payload failed generated schema decoding".into());}
        pieces.into_iter().map(|piece|{
        let key=(stream.to_owned(),direction=="in",route,part,piece.object());
        if let state::Notify::Root(root)=&piece {
            if usize::try_from(root.count).unwrap_or(usize::MAX)>self.limit.div_ceil(state::CHUNK) {
                self.problems.insert(format!("state {:?} exceeds reconstruction budget",key));return String::new();
            }
            if self.versions.get(&key).is_some_and(|v|*v<root.version)&&self.models.get(&key).is_some_and(|r|!r.complete()&&!r.gone()) {
                self.unsettle(format!("superseded incomplete state {:?}",key),&key);
            }
            if self.versions.get(&key).is_none_or(|v|*v<root.version) {self.roots.insert(key.clone(),root.root.clone());}
            self.versions.entry(key.clone()).and_modify(|version| *version=(*version).max(root.version)).or_insert(root.version);
        }
        if matches!(&piece,state::Notify::Gone(_))&&self.models.get(&key).is_some_and(|r|!r.complete()&&!r.gone()) {
            self.unsettle(format!("gone before complete state {:?}",key),&key);
        }
        let replica=self.models.entry(key.clone()).or_default();
        if !replica.apply(piece){return String::new()}
        let part=method.split('.').next().unwrap_or("");
        let bytes=replica.state().expect("complete replica").bytes();
        if part=="stats" {
            return match crate::records::frames(&bytes) {
                Some(frames)=>frames.into_iter().map(|bytes|frame(stream,direction,bytes,self,false).unwrap_or_else(||UNKNOWN.into())).collect::<Vec<_>>().join("; "),
                None=>{self.problems.insert(format!("malformed stats state {:?}",key));String::new()},
            };
        }
        if part=="files"&&self.files.get(&key)==Some(&true) {
            return format!(" state file_bytes object={} bytes={}{}",key.4,bytes.len(),self.matches("files.read","data",&bytes).join(""));
        }
        let model=match part {"mux"=>"mux_value","pty"=>"pty_value","files" if self.files.get(&key)==Some(&false)=>"files_listings","chat"=>"chat_state","git"=>"git_value",_=>""};
        let Some(form)=SCHEMA.form(model) else{self.problems.insert(format!("unregistered state model {part}"));return String::new()};
        format!(" state {model} object={}{}",key.4,self.fields(&SCHEMA,model,form,&bytes))
        }).collect::<Vec<_>>().concat()
    }
}


/// One sized protocol frame, shared by frame streams and asynchronous SSH questions in the reactor's tape.
fn frame(stream: &str, direction: &str, bytes: &[u8], calls: &mut Calls, render: bool) -> Option<String> {
    let mut c = Cursor::new(bytes);
    let size = usize::try_from(c.varint()?).ok()?;
    let body = c.take(size)?;
    if c.more() { return None }
    let envelope = Envelope::decode(body)?;
    if let Envelope::Call(call)=&envelope {
        if let Some(command)=SCHEMA.command((call.part,call.command)) {calls.have(stream,direction,call.route,call.part,command.2,&call.params);}
        if (call.part,call.command)==(<api::commands::FilesRelease as api::Call>::PART,<api::commands::FilesRelease as api::Call>::ID)
            && let Some(api::Command::Files(api::command::Files::Release(release)))=api::Command::read(call.part,call.command,&call.params)
            && let Some(key)=release.lease.and_then(|lease|calls.leases.get(&(stream.to_owned(),call.route,lease))) {
            calls.released.insert(key.clone());
        }
        if call.part==<api::commands::FilesOpen as api::Call>::PART && let Some(api::Command::Files(command))=api::Command::read(call.part,call.command,&call.params) {
            let opened=match command {api::command::Files::Open(p)=>Some((p.object,false)),api::command::Files::Read(p)=>Some((p.object,true)),_=>None};
            if let Some((object,bytes))=opened {calls.files.insert((stream.to_owned(),direction!="in",call.route,call.part,object),bytes);}
        }
    }
    // A read's answer: the state it streams (its root's object) under the lease the reader releases it by.
    if let Envelope::Result(reply)=&envelope && let Outcome::Ok(bytes)=&reply.outcome
        && calls.methods.get(&(stream.to_owned(),direction!="in",reply.route,reply.call)).copied()==Some((<api::commands::FilesRead as api::Call>::PART,<api::commands::FilesRead as api::Call>::ID))
        && let Some(read)=<api::commands::FilesRead as api::Call>::read_result(bytes)
        && let (Some(root),Some(lease))=(read.root,read.lease) {
        calls.leases.insert((stream.to_owned(),reply.route,lease),(stream.to_owned(),direction=="in",reply.route,<api::commands::FilesRead as api::Call>::PART,root.object));
    }
    let fields=match &envelope {
        Envelope::Call(call)=>SCHEMA.command((call.part,call.command)).map(|c|calls.fields(&SCHEMA,&name((call.part,call.command)),c.2,&call.params)),
        Envelope::Notify(n)=>SCHEMA.notify((n.part,n.notify)).map(|form|calls.fields(&SCHEMA,notify((n.part,n.notify)).unwrap_or("notify"),form,&n.data)),
        Envelope::Result(reply)=>if let Outcome::Ok(bytes)=&reply.outcome {
            calls.methods.get(&(stream.to_owned(),direction!="in",reply.route,reply.call)).copied().and_then(|id|SCHEMA.command(id).and_then(|c|c.3).map(|form|calls.fields(&SCHEMA,&name(id),form,bytes)))
        }else{None},
        _=>None,
    }.unwrap_or_default();
    let value = match envelope {
        Envelope::Call(call) => {
            let id = (call.part, call.command);
            calls.methods.insert((stream.to_owned(), direction == "in", call.route, call.call), id);
            let form = SCHEMA.commands.iter().find(|e|(e.0,e.1) == id).map(|e|e.2);
            format!("route={} call={} {} params={}", call.route, call.call, name(id), decoded(api::Command::read(id.0, id.1, &call.params), form, &call.params, render))
        }
        Envelope::Cancel(cancel) => {
            let method = calls.methods.get(&(stream.to_owned(), direction == "in", cancel.route, cancel.call)).copied().map(name).unwrap_or_else(|| "unknown".into());
            format!("route={} call={} cancel {method}", cancel.route, cancel.call)
        }
        Envelope::Result(reply) => {
            let id = calls.methods.get(&(stream.to_owned(), direction != "in", reply.route, reply.call)).copied();
            let method = id.map(name).unwrap_or_else(|| "unknown".into());
            let value = match reply.outcome {
                Outcome::Ok(bytes) => {
                    let state=id.and_then(|id|SCHEMA.command(id).and_then(|c|c.3).map(|form|calls.state(stream,direction,reply.route,id.0,&name(id),form,&bytes))).unwrap_or_default();
                    format!("value={}{}",id.and_then(command).map_or_else(||format!("{UNKNOWN} {bytes:?}"),|c|c.1(&bytes,render)),state)
                },
                Outcome::Error(error) => format!("error={error:?}"),
                other => format!("value={other:?}"),
            };
            format!("route={} call={} {method} {value}", reply.route, reply.call)
        }
        Envelope::Notify(n) => {
            let method = notify((n.part, n.notify)).map(str::to_owned).unwrap_or_else(|| format!("{}.{}", n.part, n.notify));
            let form = SCHEMA.notifies.iter().find(|e|(e.0,e.1) == (n.part,n.notify)).map(|e|e.2);
            let state=form.map(|form|calls.state(stream,direction,n.route,n.part,&method,form,&n.data)).unwrap_or_default();
            format!("route={} notify {method} value={}{}", n.route, decoded(api::Notify::read(n.part, n.notify, &n.data), form, &n.data, render),state)
        }
        other => format!("{other:?}"),
    };
    Some(annotated(format!("{direction} {stream} {value}{fields}"),SCHEMA.audit(SCHEMA.form("envelope"),body),body))
}

fn record(stream: &str, op: &str, bytes: &[u8], output: bool, error: bool, calls: &mut Calls, render: bool) -> String {
    use crate::records::Shape;
    let shape=if error {Shape::Value}else{crate::records::shape(stream,op,output)};
    if !shape.validate(bytes) { return format!("{UNKNOWN}: native {shape:?} {:?}",if render {bytes}else{&[]}) }
    let fields=shape.form().map(|form|calls.fields(&SCHEMA,&format!("{stream}:{op}"),form,bytes)).unwrap_or_default();
    let value=match shape {
        Shape::Frames => crate::records::frames(bytes).unwrap().into_iter()
            .map(|bytes|frame(stream,"in",bytes,calls,render).unwrap_or_else(||UNKNOWN.into())).collect::<Vec<_>>().join("; "),
        Shape::Named(name) => named(name,bytes,render).unwrap_or_else(||UNKNOWN.into()),
        Shape::Command(id,true) => command(id).map(|c|c.1(bytes,render)).unwrap_or_else(||UNKNOWN.into()),
        Shape::Command(id,false) => decoded(api::Command::read(id.0,id.1,bytes),shape.form(),bytes,render),
        Shape::Value => {
            let mut text=if render {plain(bytes,true)}else if bytes.is_empty() {"()".into()}else{decoded(api::SystemValue::decode(bytes),shape.form(),bytes,render)};
            if !bytes.is_empty() && let Ok(value)=messages::value::read(bytes) {
                let mut pending=vec![(String::new(),messages::value::view(&value))];
                for _ in 0.. {
                    let Some((path,value))=pending.pop() else {break};
                    if let Some(fields)=value.fields() {
                        for (name,value) in fields {
                            let path=if path.is_empty(){name.into()}else{format!("{path}.{name}")};
                            if name=="process" && !value.is_null() {
                                if !value.bytes().is_some_and(|process|Shape::Named("ssh_process").validate(process)) {
                                    calls.problems.insert(format!("{stream}:{op} {path} failed generated ssh_process decoding"));
                                    text+=&format!(" {path}={UNKNOWN}");
                                } else {
                                    let process=value.bytes().unwrap();
                                    text+=&format!(" {path}={}{}",named("ssh_process",process,render).unwrap(),calls.fields(&SCHEMA,&path,SCHEMA.form("ssh_process").unwrap(),process));
                                }
                            }
                            pending.push((path,value));
                        }
                    } else if let Some(values)=value.array() {
                        for (index,value) in values.enumerate(){pending.push((format!("{path}.{index}"),value));}
                    }
                }
            } else if !bytes.is_empty() {
                calls.problems.insert(format!("{stream}:{op} failed native value tree decoding"));
                text+=UNKNOWN;
            }
            text
        },
        Shape::Text => if render {format!("{:?}",std::str::from_utf8(bytes).unwrap())}else{String::new()},
        Shape::Bytes => format!("{}{}",if render {readable(&format!("{bytes:?}"))}else{String::new()},calls.matches(&format!("{stream}:{op}"),"data",bytes).join("")),
        Shape::Start => format!("slot={} local={}",bytes[0],bytes[1]!=0),
        Shape::Slot => format!("slot={}",bytes[0]),
        Shape::Fixed(_) => if render {format!("{bytes:?}")}else{String::new()},
    };
    value+&fields
}

/// Print one line per capture record. Names and result decoders come from the protocol definitions; unknown data
/// remains visible. Calls are keyed by stream, route and call id, so separate links cannot borrow each other's type.
pub fn inspect(input: impl Read, limit: usize, output: impl Write) -> io::Result<()> {
    walk(input, limit, output, true, &[], false).map(|_|())
}

fn walk(input: impl Read, limit: usize, mut output: impl Write, render: bool, needles: &[Vec<u8>], strict: bool) -> io::Result<BTreeMap<String,BTreeSet<String>>> {
    let mut reader = Reader::new(input, limit)?;
    let mut kinds=BTreeMap::new();let mut unknown=false;let mut lossy=false;let mut cut=false;
    let mut calls=Calls::new();calls.matcher=Matcher::new(needles.to_vec());calls.limit=limit;
    for _ in 0.. {
        // A process killed while it wrote leaves its capture cut: the records before the cut are what it did.
        let entry = match reader.next() { Ok(entry) => entry, Err(error) if trace::cut(&error) => { cut = true; None }, Err(error) => return Err(error) };
        let Some(entry) = entry else { break };
        let stream = &entry.stream;
        let mut text = match &entry.event {
            Event::Open(open) => {
                kinds.insert(stream.clone(), open.kind);lossy|=open.kind==Kind::DATAGRAMS;
                let mut text = format!("open {stream} pid={:?} system={:?}", open.pid, String::from_utf8_lossy(&open.name));
                if !matches!(open.kind,Kind::FRAMES|Kind::BYTES|Kind::DATAGRAMS|Kind::ENGINE|Kind::RECORDS) {
                    text += &format!(" [{UNKNOWN}: capture_kind variant={} {:?}]",open.kind.0,[open.kind.0]);
                }
                text
            }
            Event::Close => { kinds.remove(stream); format!("close {stream}") }
            Event::Record(op, args, answer) => {
                crate::records::validate(stream,op,args,answer,entry.error.is_some())?;
                calls.environment(stream,op,args)?;
                calls.carried(stream,op,args)?;
                let args = record(stream,op,args,false,false,&mut calls,render);
                let answer = record(stream,op,answer,true,entry.error.is_some(),&mut calls,render);
                format!("record {stream} {op} args={args} output={answer}")
            },
            Event::Read(bytes, _) | Event::Write(bytes, _) if kinds.get(stream) == Some(&Kind::FRAMES) => {
                let direction = if matches!(entry.event, Event::Read(..)) { "in" } else { "out" };
                frame(stream, direction, bytes, &mut calls, render).expect("Reader checked one whole frame")
            }
            Event::Read(bytes, _) | Event::Write(bytes, _) if kinds.get(stream) == Some(&Kind::ENGINE) => {
                format!("{} {stream} {}", if matches!(entry.event, Event::Read(..)) { "in" } else { "out" }, engine(bytes, render))
            }
            Event::Read(bytes, _) | Event::Write(bytes, _) if stream == "reactor" && kinds.get(stream) == Some(&Kind::BYTES) => {
                // Recorder::pass writes the generated SystemValue, including newly added pass fields.
                format!("{stream} pass {}", decoded(api::SystemValue::decode(bytes), SCHEMA.form("system_value"), bytes, render))
            }
            Event::Read(bytes, _) | Event::Write(bytes, _) if kinds.get(stream).is_some_and(|k|!matches!(*k,Kind::BYTES|Kind::DATAGRAMS)) => {
                format!("{stream} {UNKNOWN} {bytes:?}")
            }
            event if render => format!("{stream} {}", readable(&format!("{event:?}"))),
            _ => stream.to_owned(),
        };
        if !reader.extra().is_empty() {
            let ty = match entry.event { Event::Open(_) => "capture_open",Event::Read(_,Some(_))|Event::Write(_,Some(_)) => "capture_peer",_ => "capture_record" };
            text += &format!(" [{UNKNOWN}: {ty} fields {:?}]",reader.extra());
        }
        unknown|=text.contains(UNKNOWN)||text.contains("opaque record bytes (schema unavailable)");
        // Search retains evidence only; every row above still goes through the same validation and state reconstruction.
        if !render && !text.contains(" needle=") && !text.contains(UNKNOWN) && !text.contains("opaque record bytes (schema unavailable)") {continue}
        write!(output, "{} {text}", entry.clock)?;
        if reader.masked() > 0 { write!(output," masked-secret-values={}",reader.masked())?; }
        if let Some(error) = entry.error { write!(output, " error={error:?}")?; }
        writeln!(output)?;
    }
    for (key,replica) in &calls.models {
        if !replica.complete()&&!replica.gone(){calls.unsettled.push((format!("incomplete state {key:?}"),key.clone(),calls.roots.get(key).cloned().unwrap_or_default()));}
        if let Some(error)=replica.failed(){calls.problems.insert(format!("state {key:?}: {error}"));}
    }
    for (problem,key,root) in std::mem::take(&mut calls.unsettled) {
        if !calls.released.contains(&key) && !calls.acknowledged.contains(&(key,root)) {calls.incomplete.insert(problem);}
    }
    // A killed process's states can stop anywhere, as a lossy link's can.
    if !lossy && !cut {calls.problems.append(&mut calls.incomplete);}
    if strict && (unknown || !calls.problems.is_empty()) {return Err(io::Error::other(format!("capture has unknown or incomplete semantic state: {}",calls.problems.iter().next().map(String::as_str).unwrap_or("unknown generated fields"))))}
    for problem in calls.problems {writeln!(output,"[{UNKNOWN}: {problem}]")?;}
    Ok(calls.environment)
}

#[cfg(test)]
#[path = "inspect.test.rs"]
mod tests;


/// Command-line capture tools share the current reader and trace container. A native system recording is a
/// different current layer, not a fallback protocol decoder. No historic wire dictionary is loaded.
#[cfg(feature = "reader")]
pub mod tools {
    use super::*;
    use std::{ffi::OsString, fs::{self,File,OpenOptions}, path::{Path,PathBuf}, os::unix::{fs::{DirBuilderExt,OpenOptionsExt},ffi::OsStringExt}};
    use trace;
    type Pair = (Vec<u8>,Vec<u8>);

    pub(super) fn files(path: &Path) -> io::Result<Vec<PathBuf>> {
        if path.is_file() { return Ok(vec![path.to_owned()]) }
        let mut result = Vec::new();
        for entry in fs::read_dir(path)? {
            let path = entry?.path();
            if path.is_symlink() { return Err(io::Error::other("capture paths must not contain symlinks")); }
            if path.is_dir() { result.extend(files(&path)?); }
            else if path.to_string_lossy().ends_with(".rpl.zst") || path.extension().is_some_and(|e|e=="rpl") { result.push(path); }
        }
        result.sort();Ok(result)
    }

    /// A capture's records, and whether its process was killed while it wrote them (cut: the records before the cut).
    fn rows(input: impl Read) -> io::Result<(trace::Header,Vec<trace::Record>,bool)> {
        let (header,rows,cut) = trace::prefix(input,super::super::LIMIT)?;
        if header.layer != trace::Layer::Native || header.wire != 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported,"not a current protocol capture"));
        }
        Ok((header,rows,cut))
    }

    pub(super) fn replace(bytes: &mut [u8], pairs: &[Pair]) -> io::Result<usize> {
        super::super::mask::text::replace(bytes,pairs)
    }

    /// Retain exact trace metadata and record boundaries. The writer's output must read back as precisely the
    /// reviewed records; the typed current reader additionally checks every protocol frame and secret marker.
    pub(super) fn rewrite(input: impl Read,pairs: &[Pair]) -> io::Result<Vec<u8>> {
        let (header,mut records,cut)=rows(input)?;
        for row in &mut records {
            replace(&mut row.args,pairs)?;replace(&mut row.output,pairs)?;
        }
        let mut writer=trace::Writer::corpus(Vec::new(),&header)?;
        for row in &records {writer.push(row)?;}
        // A cut capture stays cut (no footer certifies it): its replay ends where its process was killed.
        let bytes=if cut {writer.unfinished()?} else {writer.finish()?};
        let (read,actual,still)=rows(bytes.as_slice())?;
        if read!=header || actual!=records || still!=cut {return Err(io::Error::other("scrub changed trace metadata or record boundaries"));}
        if header.wire==0 {
            let mut reader=Reader::new(bytes.as_slice(),super::super::LIMIT)?;
            for _ in 0.. {match reader.next() {Ok(Some(_))=>{},Ok(None)=>break,Err(error) if cut&&trace::cut(&error)=>break,Err(error)=>return Err(error)}}
        }
        Ok(bytes)
    }

    /// Replays every helper (reactor) capture under `source` on this helper's replay-worker, one process each, within
    /// `timeout`: a line per capture (status, milliseconds, path) and a report.jsonl row in the new `output`, beside each
    /// capture's stderr and diagnostics. Status: pass, fail (diverged), timeout, or skip (holds I/O replay cannot answer).
    fn replay(source: &Path, output: &Path, timeout: std::time::Duration) -> io::Result<Vec<(PathBuf,&'static str)>> {
        use codegen::json::Json;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(output.parent().filter(|path|!path.as_os_str().is_empty()).unwrap_or(Path::new(".")))?;
        fs::DirBuilder::new().mode(0o700).create(output)?;
        let worker=std::env::current_exe()?.with_file_name("replay-worker");
        let mut report=OpenOptions::new().write(true).create_new(true).mode(0o600).open(output.join("report.jsonl"))?;
        let mut rows=Vec::new();
        for file in files(source)? {
            if !Reader::new(File::open(&file)?,super::super::LIMIT)?.next()?.is_some_and(|entry|entry.stream=="reactor") {continue}
            let relative=if source.is_file(){PathBuf::from(file.file_name().unwrap())}else{file.strip_prefix(source).unwrap().to_owned()};
            let index=format!("{:06}",rows.len());
            let (log,scratch)=(output.join(format!("{index}.stderr")),output.join(format!("{index}.scratch")));
            let started=std::time::Instant::now();
            let mut child=std::process::Command::new(&worker).arg("--case").arg(&file).arg("-").arg(&scratch)
                .env("DISPATCH_REPLAY_DIAGNOSTICS",output.join(format!("{index}.mismatch")))
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped())
                .stderr(OpenOptions::new().write(true).create_new(true).mode(0o600).open(&log)?).spawn()?;
            let status=loop {
                if let Some(status)=child.try_wait()? {break Some(status)}
                if started.elapsed()>=timeout {child.kill()?;child.wait()?;break None}
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            let mut answer=String::new();
            child.stdout.take().unwrap().read_to_string(&mut answer)?;
            let _=fs::remove_dir_all(&scratch);
            let status=match status {
                None=>"timeout",
                Some(status) if status.success()=>"pass",
                Some(_) if answer.contains("\"status\":\"not replayable\"")=>"skip",
                Some(_)=>"fail",
            };
            let mut diagnostic=String::new();
            File::open(&log)?.take(4096).read_to_string(&mut diagnostic).ok();
            let milliseconds=started.elapsed().as_millis() as i64;
            let name=relative.to_string_lossy().into_owned();
            let row=Json::Object(vec![("capture".into(),Json::Text(name.clone())),("status".into(),Json::Text(status.into())),
                ("rerun".into(),Json::Bool(status!="pass")),("milliseconds".into(),Json::Number(milliseconds)),
                ("stderr".into(),Json::Text(log.to_string_lossy().into_owned())),("diagnostic".into(),Json::Text(diagnostic))]);
            writeln!(report,"{}",row.write())?;
            println!("{status}\t{milliseconds}ms\t{name}");
            rows.push((file,status));
        }
        Ok(rows)
    }

    /// Native reactors of `source` that pass replay; any other fails, each named (scrub checks before and after).
    fn passing(source: &Path, output: &Path) -> io::Result<usize> {
        let rows=replay(source,output,TIMEOUT)?;
        let failed=rows.iter().filter(|(file,status)|*status!="pass" && {println!("NOT REPLAYING {}",file.display());true}).count();
        if failed>0 {return Err(io::Error::other(format!("native replay failed for {failed} captures")))}
        fs::remove_dir_all(output)?;
        Ok(rows.len())
    }

    /// A hung replay, not a slow one: the largest recorded sessions replay in well under a minute (upstream's bound).
    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

    /// Drop only captures whose helper replay differs. A timeout or unsupported replay is kept for diagnosis;
    /// app journals remain the app replay's to judge. Protocol versions are append-only, not producer hashes.
    fn prune(directory:&Path, dry:bool) -> io::Result<()> {
        let directory=fs::canonicalize(directory)?;
        let output=directory.join(format!(".prune-{}",std::process::id()));
        let result=(|| {
            let rows=replay(&directory,&output,TIMEOUT)?;
            let mut dropped=0;
            for (file,status) in &rows {
                match *status {
                    "timeout"|"skip"=>println!("keep {}: {status}",file.display()),
                    "fail"=>{
                        println!("{} {}: {status}",if dry{"would drop"}else{"drop"},file.display());
                        if !dry { fs::remove_file(file)?; }
                        dropped+=1;
                    },
                    _=>{},
                }
            }
            println!("{} of {} helper captures replay on {}",rows.len()-dropped,rows.len(),std::env::current_exe()?.display());
            Ok(())
        })();
        let cleanup=fs::remove_dir_all(&output);
        result.and(cleanup)
    }

    fn list(path: &str) -> io::Result<Vec<(Vec<u8>,Option<Vec<u8>>)>> {
        let list=fs::read_to_string(path)?.lines().filter(|line|!line.is_empty() && !line.starts_with('#')).map(|line| {
            let (a,b)=line.split_once('\t').map_or((line,None),|(a,b)|(a,Some(b)));
            (a.as_bytes().to_vec(),b.map(|value|value.as_bytes().to_vec()))
        }).collect::<Vec<_>>();
        if list.iter().any(|(needle,_)|needle.is_empty()) {return Err(io::Error::other("empty needle"))}
        Ok(list)
    }

    fn text(path: &Path) -> io::Result<String> {
        let mut output=Vec::new();
        walk_file(path,&mut output,true,&[],false)?;
        String::from_utf8(output).map_err(io::Error::other)
    }

    fn walk_file(path: &Path, mut output: impl Write, render: bool, needles: &[Vec<u8>], strict: bool) -> io::Result<BTreeMap<String,BTreeSet<String>>> {
        #[cfg(feature="mosh")]
        {
            let (mut probe,header)=trace::Reader::new(File::open(path)?,super::super::LIMIT)?;
            if header.wire==0 && probe.next()?.is_some_and(|row|row.section=="link/1"&&row.op=="link.open") {
                use crate::mosh::Body;
                let mut reader=crate::mosh::Reader::new(File::open(path)?,super::super::LIMIT)?;
                let mut calls=Calls::new();calls.matcher=Matcher::new(needles.to_vec());let mut unknown=false;
                for _ in 0.. {
                    let Some(entry)=reader.next()? else {break};
                    let value=match &entry.body {
                        Body::Event(v)=>Some(("capture_mosh_event",v.encoded())),
                        Body::Input(v)=>Some(("capture_mosh_input",v.encoded())),
                        Body::Packet(_,v)=>Some(("capture_mosh_packet",v.encoded())),
                        Body::Instruction(v)=>Some(("capture_mosh_instruction",v.encoded())),
                        Body::Bad(v)=>Some(("capture_mosh_bad",v.encoded())),
                        Body::Receive(v)=>Some(("capture_mosh_receive",v.encoded())),
                        Body::Screen(v)=>Some(("capture_mosh_screen",v.encoded())),
                        Body::Close=>None,
                    };
                    let fields=if let Some((name,bytes))=value {calls.fields(&messages::SCHEMA,name,messages::SCHEMA.form(name).ok_or_else(||io::Error::other("missing generated Mosh schema"))?,&bytes)}else{String::new()};
                    unknown|=fields.contains(UNKNOWN);
                    if render {writeln!(output,"{entry:?}{fields}")?;}else if fields.contains(" needle=")||fields.contains(UNKNOWN){writeln!(output,"{}{fields}",entry.clock)?;}
                }
                if strict&&(unknown||!calls.problems.is_empty()){return Err(io::Error::other("Mosh capture has unknown generated fields"))}
                for problem in calls.problems {writeln!(output,"[{UNKNOWN}: {problem}]")?;}
                return Ok(calls.environment);
            }
        }
        walk(File::open(path)?,super::super::LIMIT,output,render,needles,strict)
    }

    fn option(args: &mut Vec<String>,name: &str) -> io::Result<Option<String>> {
        let Some(at)=args.iter().position(|a|a==name) else {return Ok(None)};
        args.remove(at);
        if at==args.len() {return Err(io::Error::other(format!("{name} needs a value")));}
        Ok(Some(args.remove(at)))
    }

    /// Inspect, diff, search and rewrite current captures. Defaults paginate at 500 lines; every truncated output
    /// says so. Privacy grep validates every complete file even when its report is paginated.
    pub fn run(arguments: &[OsString]) -> io::Result<()> {
        let mut args=arguments.iter().map(|a|a.to_str().map(str::to_owned).ok_or_else(||io::Error::other("non-UTF-8 argument"))).collect::<io::Result<Vec<_>>>()?;
        let usage=||io::Error::other("usage: capture replay DIR [--output DIR] [--timeout SECONDS] [--completion required] | prune DIR [--dry-run] | inspect FILE [--from N] [--limit N] | diff LEFT RIGHT | grep PATH... --needles FILE | replace DIR OUT --needles FILE [--ips] [--dry-run] | store STAGE REPLAYS [--failed]");
        if args.is_empty(){return Err(usage())}
        let command=args.remove(0);
        let limit=option(&mut args,"--limit")?.map(|s|s.parse::<usize>()).transpose().map_err(io::Error::other)?.unwrap_or(500);
        let from=option(&mut args,"--from")?.map(|s|s.parse::<usize>()).transpose().map_err(io::Error::other)?.unwrap_or(0);
        let needles=option(&mut args,"--needles")?.map(|p|list(&p)).transpose()?;
        if let Some(path)=option(&mut args,"--files-from")? {args.extend(fs::read_to_string(path)?.lines().filter(|line|!line.is_empty()).map(str::to_owned));}
        let ips=args.iter().position(|a|a=="--ips").map(|at|args.remove(at)).is_some();
        let dry=args.iter().position(|a|a=="--dry-run").map(|at|args.remove(at)).is_some();
        let failed=args.iter().position(|a|a=="--failed").map(|at|args.remove(at)).is_some();
        match command.as_str() {
            "inspect" => {
                let [path]=&args[..] else {return Err(usage())};
                let text=text(Path::new(path))?;
                for line in text.lines().skip(from).take(limit){println!("{line}");}
                if text.lines().count()>from.saturating_add(limit){println!("... more records: use --from {}",from.saturating_add(limit));}
            }
            "diff" => {
                let [left,right]=&args[..] else {return Err(usage())};
                let compared=super::diff::compare(Path::new(left),Path::new(right),1)?;
                super::diff::print(&compared,limit,&mut io::stdout().lock())?;
                if !compared.groups.is_empty() || !compared.unpaired.is_empty() {return Err(io::Error::other("captures differ"));}
            }
            "grep" => {
                if args.is_empty(){return Err(usage())}
                let pairs=needles.ok_or_else(usage)?.into_iter().map(|(needle,_)|(needle,Vec::<u8>::new())).collect::<Vec<_>>();let mut env=BTreeMap::new();let mut hits=Vec::new();let mut count=0;let mut unknown=Vec::new();
                let matcher=Matcher::new(pairs.iter().map(|p|p.0.clone()).collect());
                for path in &args {for file in files(Path::new(path))? {
                    let (mut reader,header)=match trace::Reader::new(File::open(&file)?,super::super::LIMIT) {Ok(value)=>value,Err(error)=>{unknown.push(format!("{}: {error}",file.display()));continue}};
                    // Decode current frames even with an empty needle set: malformed/unknown frames stay visible.
                    let decoded=if header.wire==0 {
                        let mut output=Vec::new();
                        match walk_file(&file,&mut output,false,&pairs.iter().map(|p|p.0.clone()).collect::<Vec<_>>(),false) {
                            Ok(environment)=>{
                                for (name,values) in environment {env.entry(name).or_insert_with(BTreeSet::new).extend(values);}
                                String::from_utf8(output).map_err(io::Error::other)?
                            },
                            Err(error)=>{unknown.push(format!("{}: {error}",file.display()));continue}
                        }
                    } else {
                        return Err(io::Error::new(io::ErrorKind::Unsupported,"not a current protocol capture"));
                    };
                    for line in decoded.lines().filter(|line|line.contains(UNKNOWN) || line.contains("opaque record bytes (schema unavailable)")) {unknown.push(format!("{}: {line}",file.display()));}
                    let relative=file.strip_prefix(Path::new(path)).ok().filter(|p|!p.as_os_str().is_empty())
                        .unwrap_or_else(||Path::new(file.file_name().unwrap()));
                    let mut found=vec![false;pairs.len()];
                    for bytes in [relative.as_os_str().as_encoded_bytes(),decoded.as_bytes()] {for index in matcher.find(bytes){found[index]=true;}}
                    for _ in 0.. {
                        let row=match reader.next() {
                            Ok(Some(row))=>row,Ok(None)=>break,
                            Err(error)=>{unknown.push(format!("{}: {error}",file.display()));break}
                        };
                        for bytes in [row.section.as_bytes(),row.op.as_bytes(),&row.args,&row.output] {for index in matcher.find(bytes){found[index]=true;}}
                    }
                    count+=1;
                    for ((needle,_),found) in pairs.iter().zip(found) {
                        if found {
                            let fields=decoded.lines().filter(|line|line.contains(" field ")&&line.contains(String::from_utf8_lossy(needle).as_ref())).collect::<Vec<_>>().join(" | ");
                            hits.push(format!("{} needle={:?}{}",file.display(),String::from_utf8_lossy(needle),if fields.is_empty(){String::new()}else{format!(" fields={fields}")}));
                        }
                    }
                }}
                if count==0 && unknown.is_empty() {return Err(io::Error::other("no captures to inspect"));}
                println!("environment at startup: {} variables in {count} captures",env.len());
                for (name,values) in env {
                    println!("  {name}: {} values",values.len());
                    for value in values {println!("    {value:?} (in recorded startup context)");}
                }
                println!("needle matches: {}",hits.len());
                for hit in hits.iter().skip(from).take(limit){println!("{hit}");}
                if hits.len()>from.saturating_add(limit){println!("... more matches: use --from {}",from.saturating_add(limit));}
                if !unknown.is_empty() {
                    for line in unknown.iter().take(limit) {eprintln!("{line}");}
                    return Err(io::Error::other(format!("{} records or files could not be fully decoded; privacy review is incomplete",unknown.len())));
                }
            }
            "prune" => {
                let [directory]=&args[..] else {return Err(usage())};
                prune(Path::new(directory),dry)?;
            }
            "replay" => {
                let output=option(&mut args,"--output")?;
                let timeout=option(&mut args,"--timeout")?.map(|value|value.parse::<u64>().ok().filter(|seconds|*seconds>0).ok_or_else(||io::Error::other("--timeout must be positive"))).transpose()?
                    .map_or(TIMEOUT,std::time::Duration::from_secs);
                // Every replay here runs to the recorded end and consumes the whole recording: required is what it does.
                if option(&mut args,"--completion")?.is_some_and(|value|value!="required") {return Err(usage())}
                let [directory]=&args[..] else {return Err(usage())};
                let directory=fs::canonicalize(directory)?;
                let output=output.map_or_else(||directory.join(format!("replay-results-{}",std::process::id())),PathBuf::from);
                let rows=replay(&directory,&output,timeout)?;
                let count=|status: &str|rows.iter().filter(|(_,row)|*row==status).count();
                let (passed,failed,timeouts,skipped)=(count("pass"),count("fail"),count("timeout"),count("skip"));
                println!("{passed} passed; {failed} failed; {timeouts} timed out; {skipped} skipped; report: {}",output.join("report.jsonl").display());
                if passed==0 || passed!=rows.len() {return Err(io::Error::other("batch replay failed; see report"))}
            }
            "store" => {
                let [stage,replays]=&args[..] else {return Err(usage())};
                if !super::store::store(Path::new(stage),Path::new(replays),failed,&mut io::stdout().lock())? {
                    return Err(io::Error::other("some passed tests were not stored"));
                }
            }
            "replace" => {
                let [source,dest]=&args[..] else {return Err(usage())};let mut needles=needles.ok_or_else(usage)?;
                let (source,dest)=(Path::new(source),Path::new(dest));
                if dest.exists(){return Err(io::Error::other("destination already exists"));}
                let inputs=files(source)?;if inputs.is_empty(){return Err(io::Error::other("no captures to rewrite"));}
                // Validate original records before the worker can consume them or any output is created.
                for file in &inputs {walk(File::open(file)?,super::super::LIMIT,io::sink(),false,&[],true).map_err(|error|io::Error::other(format!("original {}: {error}",file.display())))?;}
                let original=dest.with_file_name(format!("{}.replay-original",dest.file_name().ok_or_else(usage)?.to_string_lossy()));
                let candidate=dest.with_file_name(format!("{}.replay-candidate",dest.file_name().ok_or_else(usage)?.to_string_lossy()));
                if !dry && (original.exists() || candidate.exists()) {return Err(io::Error::other("replay scratch already exists"));}
                let before=if dry {None}else{Some(passing(source,&original)?)};
                if ips {
                    for file in &inputs {
                        let (mut reader,_)=trace::Reader::new(File::open(file)?,super::super::LIMIT)?;
                        for _ in 0.. {let Some(row)=reader.next()? else {break};
                            super::super::mask::text::ips(&row.args,&mut needles);
                            super::super::mask::text::ips(&row.output,&mut needles);
                        }
                        super::super::mask::text::ips(file.strip_prefix(source).unwrap_or(file).as_os_str().as_encoded_bytes(),&mut needles);
                    }
                }
                let pairs=super::super::mask::text::pairs(&needles)?;
                // Complete validation before creating output; all writes are create-new, private files.
                for file in &inputs {
                    let bytes=rewrite(File::open(file)?,&pairs)?;
                    walk(std::io::Cursor::new(bytes),super::super::LIMIT,io::sink(),false,&[],true).map_err(|error|io::Error::other(format!("rewritten {}: {error}",file.display())))?;
                }
                if dry {println!("dry-run: {} complete captures validated; destination {}",inputs.len(),dest.display());return Ok(())}
                let before=before.unwrap();
                for file in &inputs {
                    let target=if source.is_file(){dest.to_owned()}else{
                        let mut relative=file.strip_prefix(source).unwrap().as_os_str().as_encoded_bytes().to_vec();
                        replace(&mut relative,&pairs)?;
                        let relative=PathBuf::from(std::ffi::OsString::from_vec(relative));
                        if relative.components().any(|part|!matches!(part,std::path::Component::Normal(_))) {return Err(io::Error::other("scrub produced an unsafe relative path"));}
                        dest.join(relative)
                    };
                    fs::DirBuilder::new().recursive(true).mode(0o700).create(target.parent().ok_or_else(usage)?)?;
                    let bytes=rewrite(File::open(file)?,&pairs)?;
                    let mut out=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&target)?;
                    out.write_all(&bytes)?;out.sync_all()?;
                }
                let after=passing(dest,&candidate)?;
                if before!=after {return Err(io::Error::other("scrub changed the native reactor count"));}
                println!("rewrote {} complete captures; {before} native reactors replayed before and after",inputs.len());
            }
            _=>return Err(usage()),
        }
        Ok(())
    }
}
