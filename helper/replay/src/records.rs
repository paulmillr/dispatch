//! Current capture container observations. A readable prefix is never certified as complete.
use captures::trace::{self,Header,Layer,Record};
use codegen::json::Json;
use messages::wire::Cursor;
use std::{collections::BTreeMap,io::{self,Read,Write}};

#[derive(Debug,PartialEq,Eq)]
pub struct Report { pub header:Header,pub records:u64,pub streams:BTreeMap<String,u8>,pub operations:BTreeMap<String,BTreeMap<String,u64>>,pub error:Option<String> }

#[derive(Clone,Copy)]
pub enum View { Summary,Records,Index,Window { start:u64,end:u64,bytes:usize } }

pub fn read(input:impl Read,limit:usize,mut row:impl FnMut(u64,&Record)->io::Result<()>) -> io::Result<Report> {
    let (mut reader,header) = trace::Reader::new(input,limit)?;
    if header.layer != Layer::Native || header.wire != 0 { return Err(io::Error::new(io::ErrorKind::Unsupported,"not a current protocol capture")) }
    let mut report = Report { header,records:0,streams:BTreeMap::new(),operations:BTreeMap::new(),error:None };
    for _ in 0.. {
        let record = match reader.next() {
            Ok(Some(record)) => record,
            Ok(None) => break,
            Err(error) => { report.error=Some(error.to_string());break },
        };
        if record.op == "open" {
            let mut args = Cursor::new(&record.args);
            if let Some(kind @ 0..=4) = args.byte() && args.bytes().is_some() { report.streams.insert(record.section.clone(),kind); }
        }
        *report.operations.entry(record.section.clone()).or_default().entry(record.op.clone()).or_default()+=1;
        row(report.records,&record)?;
        report.records += 1;
    }
    Ok(report)
}

fn number(value:u64) -> io::Result<Json> { Ok(Json::Number(value.try_into().map_err(|_|io::Error::other("report integer exceeds JSON range"))?)) }
fn bytes(value:&[u8]) -> Json {
    use std::fmt::Write as _;
    let mut text=String::with_capacity(value.len().saturating_mul(2));
    for byte in value { write!(text,"{byte:02x}").expect("String write"); }
    Json::Text(text)
}

pub fn inspect(input:impl Read,limit:usize,view:View,mut out:impl Write) -> io::Result<()> {
    let report = read(input,limit,|index,row| {
        if matches!(view,View::Summary) || matches!(view,View::Window { start,end,.. } if row.clock<start || row.clock>end) { return Ok(()) }
        let mut fields = vec![("type".into(),Json::Text("record".into())),("record".into(),number(index)?),("clock".into(),number(row.clock)?),
            ("section".into(),Json::Text(row.section.clone())),("op".into(),Json::Text(row.op.clone())),("sequence".into(),number(row.sequence)?),
            ("error".into(),row.error.map_or(Json::Null,|v|Json::Number(v.into())))];
        match view {
            View::Records => fields.extend([("args".into(),bytes(&row.args)),("output".into(),bytes(&row.output))]),
            View::Window { bytes:limit,.. } => for (name,value) in [("args",&row.args),("output",&row.output)] {
                fields.push((name.into(),Json::Object(vec![("bytes".into(),number(value.len() as u64)?),("head".into(),bytes(&value[..value.len().min(limit)]))])));
            },
            _ => {},
        }
        writeln!(out,"{}",Json::Object(fields).write())
    })?;
    let streams=report.streams.iter().map(|(name,kind)|(name.clone(),Json::Number((*kind).into()))).collect();
    let operations=report.operations.iter().map(|(name,ops)|Ok((name.clone(),Json::Object(ops.iter().map(|(op,n)|Ok((op.clone(),number(*n)?))).collect::<io::Result<_>>()?)))).collect::<io::Result<_>>()?;
    let value = Json::Object(vec![("type".into(),Json::Text("summary".into())),("layer".into(),Json::Text("native".into())),
        ("wire".into(),number(report.header.wire)?),("records".into(),number(report.records)?),("complete".into(),Json::Bool(report.error.is_none())),
        ("streams".into(),Json::Object(streams)),("operations".into(),Json::Object(operations)),
        ("error".into(),report.error.as_ref().map_or(Json::Null,|v|Json::Text(v.clone())))]);
    writeln!(out,"{}",value.write())?;
    if let Some(error) = report.error { return Err(io::Error::new(io::ErrorKind::InvalidData,error)) }
    Ok(())
}

#[cfg(test)]
#[path = "records.test.rs"]
mod tests;
