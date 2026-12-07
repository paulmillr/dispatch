//! The capture reader: records, latency, container checks or raw expansion for privacy review.
use std::{fs::File, io::{self, Write}, process::ExitCode};

#[cfg(test)]
#[path = "../capture.test.rs"]
mod tests;

fn check(input: impl io::Read, limit: usize, mut output: impl Write) -> io::Result<bool> {
    use codegen::json::Json;
    use trace;
    let (mut header,mut records) = (None,0u64);
    let result = (|| -> io::Result<()> {
        let (mut reader,value) = trace::Reader::new(input,limit)?;
        header = Some(value);
        for _ in 0.. {
            if reader.next()?.is_none() { break }
            records += 1;
        }
        Ok(())
    })();
    let error = result.err().map(|e|e.to_string());
    let layer = header.as_ref().map(|h|if h.layer == trace::Layer::App { "app" } else { "native" });
    let value = Json::Object(vec![
        ("layer".into(),layer.map_or(Json::Null,|v|Json::Text(v.into()))),
        ("wire".into(),header.as_ref().map_or(Json::Null,|h|Json::Number(h.wire as i64))),
        ("records".into(),Json::Number(records as i64)),("complete".into(),Json::Bool(error.is_none())),
        ("error".into(),error.as_ref().map_or(Json::Null,|v|Json::Text(v.clone()))),
    ]);
    output.write_all(value.write().as_bytes())?;
    writeln!(output)?;
    Ok(error.is_none())
}

fn main() -> ExitCode {
    eprintln!("capture: built definitions sha256={}", env!("DISPATCH_CAPTURE_DEFINITIONS"));
    if std::env::args().nth(1).is_some_and(|a| matches!(a.as_str(), "inspect"|"diff"|"grep"|"replace"|"store")) {
        return match dispatch_protocol_captures::tools::run(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("capture: {error}"); ExitCode::FAILURE }
        };
    }
    let read = || -> io::Result<()> {
        let mut args = std::env::args_os().skip(1);
        let usage = || io::Error::new(io::ErrorKind::InvalidInput, "usage: capture [--latency|--check|--expand] FILE [expanded-limit-bytes]");
        let first = args.next().ok_or_else(usage)?;
        let mode = match first.to_str() { Some("--latency")=>"latency",Some("--check")=>"check",Some("--expand")=>"expand",_=>"inspect" };
        let path = if mode == "inspect" { first } else { args.next().ok_or_else(usage)? };
        let limit = args.next().map(|value| value.to_str().and_then(|s| s.parse::<usize>().ok()).ok_or_else(usage)).transpose()?.unwrap_or(dispatch_protocol_captures::LIMIT);
        if args.next().is_some() { return Err(usage()); }
        let mut output = io::BufWriter::new(io::stdout().lock());
        let input = File::open(path)?;
        let whole = match mode {
            "latency" => { dispatch_protocol_captures::latency(input,limit,&mut output)?;true },
            "check" => check(input,limit,&mut output)?,
            "expand" => { trace::expand(input,limit,&mut output)?;true },
            _ => { dispatch_protocol_captures::inspect(input,limit,&mut output)?;true },
        };
        output.flush()?;
        if whole { Ok(()) } else { Err(io::Error::other("capture is incomplete; see the container report")) }
    };
    match read() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("capture: {error}"); ExitCode::FAILURE }
    }
}

#[cfg(test)]
mod test_capture {
    use dispatch_protocol_captures as captures;
    include!("../../tests/support.rs");
}
