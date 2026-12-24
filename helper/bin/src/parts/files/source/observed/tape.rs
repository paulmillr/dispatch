use super::{Metadata, Request, Value, model::Model};
use crate::value as capture;
use captures::trace::Record;
use std::{collections::{BTreeMap, BTreeSet, VecDeque}, fs::File, io::{self, Write}, os::unix::fs::{FileExt, OpenOptionsExt}, path::Path};

fn invalid(record: u64, why: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, format!("file I/O record {record}: {why}")) }
fn request(value: &Request, tick: u64) -> io::Result<(&'static str, Vec<u8>)> {
    use crate::value as v;
    Ok(match value {
        Request::Open(path) => ("open", v::bytes(path).encoded()),
        Request::Read(at,len) => ("read.at",v::list(vec![v::unsigned(*at),v::unsigned(*len as u64)]).encoded()),
        Request::Metadata => ("metadata",v::null().encoded()), Request::Close => ("close",v::null().encoded()),
        Request::Queue => ("queue",v::unsigned(tick).encoded()),Request::Ready => ("ready",v::unsigned(tick).encoded()),
        Request::Cache(op,args) => (op,v::bytes(args).encoded()),
    })
}
fn output(value:&Value)->io::Result<Vec<u8>> {
    use crate::value as v;
    Ok(match value {
        Value::Unit|Value::Path(None)=>v::null(),Value::Bytes(bytes)|Value::Path(Some(bytes))=>v::bytes(bytes),
        Value::Metadata(m)=>v::list(vec![v::boolean(m.regular),v::unsigned(m.size),v::unsigned(m.device),v::unsigned(m.inode),v::text(&m.modified.to_string()),v::text(&m.changed.to_string())]),
    }.encoded())
}

/// The sections a files tape writes: its source files, disk jobs and read caches.
pub fn owns(section: &str) -> bool {
    ["file/", "job/", "cache/"].iter().any(|prefix| section.starts_with(prefix))
}

/// Keeps every observation on the reactor's tape (tape.rs), a failure as core's error object (its kind and number kept).
pub struct Recorder { tape: crate::tape::Tape, kept: u64, contract:bool, active: BTreeSet<String> }
impl Recorder {
    pub fn new(tape: crate::tape::Tape) -> Self { Self { tape, kept: 0, contract:false, active: BTreeSet::new() } }
    pub fn bind(&mut self,owner:(&str,u64),ordinal:u64,id:u64)->io::Result<u64>{
        if !self.contract{self.tape.fact("file/bind","contract",capture::null().encoded(),||Ok(Vec::new()),crate::io::unit)?;self.contract=true;}
        self.tape.fact(&format!("file/bind/{}/{}",owner.0,owner.1),"open",capture::unsigned(ordinal).encoded(),||Ok(capture::unsigned(id).encoded()),number)
    }
    pub fn call(&mut self, stream: &str, now: u64, tick: u64, value: &Request, result: io::Result<Value>) -> io::Result<Value> {
        let (op, args) = request(value, tick)?;
        let (output, error) = match &result {
            Ok(value) => (output(value)?, None),
            Err(error) => (capture::error(error), Some(i32::from(messages::ErrorCode::IO_FAILURE.0))),
        };
        self.tape.keep(Record { section: stream.into(), clock: now.checked_mul(1_000_000).expect("file clock fits nanoseconds"), op: op.into(), args,
            sequence: 0, output, error });
        self.kept += 1;
        match value {
            Request::Open(_) | Request::Queue => { assert!(self.active.insert(stream.into()), "file I/O stream starts once"); }
            Request::Close | Request::Ready => { assert!(self.active.remove(stream), "file I/O stream was active"); }
            Request::Cache(..) => {}
            _ => assert!(self.active.contains(stream), "file observation belongs to an open file"),
        }
        result
    }
    pub fn finish(&mut self) -> io::Result<()> {
        if !self.active.is_empty() { return Err(invalid(self.kept, "file or disk job is still active")) }
        Ok(())
    }
}

/// Physical I/O observations decoded from generated SystemValue records.
#[derive(Clone, Debug)]
pub(super) enum Stored { Unit, Metadata(Metadata), Bytes(u64, usize), Path(Option<Vec<u8>>), Error(Vec<u8>) }
fn failure(output:&[u8])->io::Error {capture::failure(output).unwrap_or_else(|error|error)}
#[derive(Clone, Debug)]
pub(super) struct Row { pub record: u64, pub clock: u64, pub tick: Option<u64>, pub request: Request, pub output: Stored }
pub struct Replay {
    bindings:Option<crate::tape::Tape>,rows: BTreeMap<String, VecDeque<Row>>, spool: File, models: Option<BTreeMap<String, Model>>,
    active: BTreeSet<String>, used: BTreeSet<String>, jobs: BTreeMap<String, (u64, Option<u64>)>,
}
impl Replay {
    /// From the files part's rows of a reactor's tape (`owns`), in their recorded order.
    pub fn new(records: Vec<Record>, scratch: &Path, stable: bool) -> io::Result<Self> {
        let bound=records.iter().filter(|row|row.section=="file/bind"||row.section.starts_with("file/bind/")).cloned().collect::<Vec<_>>();
        let bindings=if bound.is_empty(){None}else{
            let headers=bound.iter().filter(|row|row.section=="file/bind").collect::<Vec<_>>();
            if headers.len()!=1||headers[0].op!="contract"||headers[0].error.is_some()||bound.first().is_none_or(|row|row.section!="file/bind"){return Err(invalid(0,"file binding contract is missing or malformed"))}
            let opened=records.iter().filter(|row|row.op=="open"&&!row.section.starts_with("file/bind")).filter_map(|row|row.section.strip_prefix("file/").and_then(|id|id.parse::<u64>().ok())).collect::<BTreeSet<_>>();
            let mut claimed=BTreeSet::new();
            for row in bound.iter().filter(|row|row.section!="file/bind"){
                if row.op!="open"||row.error.is_some(){return Err(invalid(0,"invalid file owner binding"))}
                let ordinal=capture::read(&row.args)?;if capture::view(&ordinal).unsigned().is_none(){return Err(invalid(0,"invalid file owner ordinal"))}
                let id=number(&row.output)?;
                if !opened.contains(&id)||!claimed.insert(id){return Err(invalid(0,"file binding has an absent or shared file identity"))}
            }
            if claimed!=opened{return Err(invalid(0,"file binding contract omits an opened file"))}
            let tape=crate::tape::Tape::replay(bound.into_iter().map(|row|(0,row)).collect());
            tape.fact("file/bind","contract",capture::null().encoded(),||unreachable!("file binding replay never records"),crate::io::unit)?;Some(tape)
        };

        std::fs::create_dir(scratch)?;
        let mut spool = File::options().read(true).write(true).create_new(true).mode(0o600).open(scratch.join("observations"))?;
        let (mut rows, mut active, mut opened) = (BTreeMap::<String, VecDeque<Row>>::new(), BTreeSet::new(), BTreeSet::new());
        let (mut sequence, mut clock, mut position) = (0, 0, 0u64);
        for row in records.into_iter().filter(|row| owns(&row.section)&&row.section!="file/bind"&&!row.section.starts_with("file/bind/")) {
            if row.clock < clock { return Err(invalid(sequence, "records are out of order")) }
            let invalid = || invalid(sequence, "operation or result does not read");
            let arguments = capture::read(&row.args).map_err(|_| invalid())?;
            let args = capture::view(&arguments);
            let value = match row.op.as_str() {
                "open" => Request::Open(args.bytes().ok_or_else(invalid)?.to_vec()),
                "cache.begin" => Request::Cache("cache.begin", args.bytes().ok_or_else(invalid)?.to_vec()),
                "cache.finish" => Request::Cache("cache.finish", args.bytes().ok_or_else(invalid)?.to_vec()),
                "metadata" if args.is_null() => Request::Metadata,
                "close" if args.is_null() => Request::Close,
                "queue" if (args.is_null() || args.unsigned().is_some()) => Request::Queue,
                "ready" if (args.is_null() || args.unsigned().is_some()) => Request::Ready,
                "read.at" => {
                    let values = args.array().ok_or_else(invalid)?.collect::<Vec<_>>();
                    if values.len() != 2 { return Err(invalid()) }
                    Request::Read(values[0].unsigned().ok_or_else(invalid)?, values[1].unsigned().and_then(|n| usize::try_from(n).ok()).ok_or_else(invalid)?)
                }
                _ => return Err(invalid()),
            };
            match &value {
                Request::Open(_) | Request::Queue if opened.insert(row.section.clone()) => { active.insert(row.section.clone()); }
                Request::Close | Request::Ready if active.remove(&row.section) => {}
                Request::Metadata | Request::Read(..) if active.contains(&row.section) => {}
                Request::Cache(..) => {}
                _ => return Err(invalid()),
            }
            let returned = capture::read(&row.output).map_err(|_| invalid())?;
            let result = capture::view(&returned);
            let output = if let Some(code) = row.error {
                if code != i32::from(messages::ErrorCode::IO_FAILURE.0) || result.get("code").is_none() { return Err(invalid()) }
                Stored::Error(row.output.clone())
            } else { match &value {
                Request::Read(_, count) => {
                    let bytes = result.bytes().filter(|b| b.len() <= *count).ok_or_else(invalid)?;
                    spool.write_all(bytes)?;
                    let stored = Stored::Bytes(position, bytes.len()); position += bytes.len() as u64; stored
                }
                Request::Cache(..) if result.is_null() => Stored::Path(None),
                Request::Cache(..) => Stored::Path(Some(result.bytes().ok_or_else(invalid)?.to_vec())),
                Request::Metadata => {
                    let fields = result.array().ok_or_else(invalid)?.collect::<Vec<_>>();
                    if fields.len() != 6 { return Err(invalid()) }
                    Stored::Metadata(Metadata { regular: fields[0].boolean().ok_or_else(invalid)?, size: fields[1].unsigned().ok_or_else(invalid)?,
                        device: fields[2].unsigned().ok_or_else(invalid)?, inode: fields[3].unsigned().ok_or_else(invalid)?,
                        modified: fields[4].string().and_then(|s| s.parse().ok()).ok_or_else(invalid)?, changed: fields[5].string().and_then(|s| s.parse().ok()).ok_or_else(invalid)? })
                }
                _ if result.is_null() => Stored::Unit,
                _ => return Err(invalid()),
            }};
            clock = row.clock;
            rows.entry(row.section).or_default().push_back(Row { record: sequence, clock: row.clock / 1_000_000, tick: args.unsigned(), request: value, output });
            sequence += 1;
        }
        if !active.is_empty() { return Err(invalid(sequence, "file or disk job did not close")) }
        let models = if stable {
            Some(rows.iter().filter(|(name,_)| name.starts_with("file/")).map(|(name, rows)|
                Ok((name.clone(), Model::new(rows, &spool, &scratch.join(name.replace('/', "-")))?))).collect::<io::Result<_>>()?)
        } else { None };
        Ok(Self { bindings,rows, spool, models, active: BTreeSet::new(), used: BTreeSet::new(), jobs: BTreeMap::new() })
    }
    pub fn bind(&mut self,owner:(&str,u64),ordinal:u64)->io::Result<Option<u64>>{
        self.bindings.as_ref().map(|tape|tape.fact(&format!("file/bind/{}/{}",owner.0,owner.1),"open",capture::unsigned(ordinal).encoded(),||unreachable!("file binding replay never opens"),number)).transpose()
    }
    fn take(&mut self, stream: &str, request: &Request) -> io::Result<Row> {
        let rows = self.rows.get_mut(stream).ok_or_else(|| invalid(0, "unrecorded file or disk job"))?;
        let row = rows.front().ok_or_else(|| invalid(0, "file stream exhausted"))?;
        if &row.request != request { return Err(invalid(row.record, "operation arguments differ")) }
        Ok(rows.pop_front().expect("checked above"))
    }
    pub fn call(&mut self, stream: &str, request: &Request) -> io::Result<Value> {
        if let Some(models) = &self.models && stream.starts_with("file/") {
            let model = models.get(stream).ok_or_else(|| invalid(0, "unrecorded file"))?;
            match request {
                Request::Open(path) => {
                    if &model.path != path || !self.used.insert(stream.into()) { return Err(invalid(model.record, "file open arguments differ")) }
                    self.active.insert(stream.into()); return Ok(Value::Unit)
                }
                Request::Metadata if self.active.contains(stream) => return Ok(Value::Metadata(model.metadata.clone())),
                Request::Read(offset, count) if self.active.contains(stream) => return model.read(*offset, *count).map(Value::Bytes),
                Request::Close if self.active.remove(stream) => return Ok(Value::Unit),
                _ => return Err(invalid(model.record, "operation on an unopened file")),
            }
        }
        let row = self.take(stream, request)?;
        match row.output {
            Stored::Unit => Ok(Value::Unit), Stored::Metadata(m) => Ok(Value::Metadata(m)), Stored::Path(path) => Ok(Value::Path(path)),
            Stored::Bytes(at, count) => { let mut bytes = vec![0; count]; self.spool.read_exact_at(&mut bytes, at)?; Ok(Value::Bytes(bytes)) }
            Stored::Error(output) => Err(failure(&output)),
        }
    }
    pub fn job(&mut self, stream: &str, request: &Request, now: u64, tick: u64) -> io::Result<Option<u64>> {
        if *request == Request::Ready {
            let &(due, pass) = self.jobs.get(stream).ok_or_else(|| invalid(0, "job was never queued"))?;
            if now < due || pass.is_some_and(|pass| tick < pass) { return Ok(Some(due)) }
        }
        let row = self.take(stream, request)?;
        match request {
            Request::Queue => {
                let ready = self.rows[stream].front().ok_or_else(|| invalid(row.record, "job has no completion"))?;
                if ready.request != Request::Ready { return Err(invalid(ready.record, "job has no completion")) }
                let due = now.checked_add(ready.clock.checked_sub(row.clock).ok_or_else(|| invalid(row.record, "job time went backwards"))?).ok_or_else(|| invalid(row.record, "job time overflow"))?;
                let pass = if self.models.is_some() { None } else {
                    row.tick.zip(ready.tick).map(|(queued, ready)| ready.checked_sub(queued).and_then(|delay| tick.checked_add(delay))
                        .ok_or_else(|| invalid(row.record, "job pass went backwards or overflowed"))).transpose()?
                };
                self.jobs.insert(stream.into(), (due, pass)); Ok(Some(due))
            }
            Request::Ready => {
                self.jobs.remove(stream).expect("ready was checked before consuming its record");
                Ok(None)
            }
            _ => unreachable!("job operation"),
        }
    }
    pub fn finish(&self) -> io::Result<()> {
        if let Some(bindings)=&self.bindings{bindings.finish()?;}
        if !self.active.is_empty() || !self.jobs.is_empty() { return Err(invalid(0, "file or disk job is still active")) }
        for (name, rows) in &self.rows {
            if self.models.is_some() && name.starts_with("file/") {
                if !self.used.contains(name) { return Err(invalid(rows[0].record, "recorded file was never opened")) }
            } else if let Some(row) = rows.front() { return Err(invalid(row.record, "unconsumed operation")) }
        }
        Ok(())
    }
}

fn number(bytes:&[u8])->io::Result<u64>{let owned=capture::read(bytes)?;capture::view(&owned).unsigned().ok_or_else(||invalid(0,"file binding identity is malformed"))}
