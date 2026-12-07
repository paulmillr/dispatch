//! A checksum-valid logical write mutation, for replay's divergence tests.
#[cfg(test)]
mod tests {
    use dispatch_protocol_captures::{Entry,Event,Reader,Report,Side,replay};
    use std::io;
    mod test_capture {
        use dispatch_protocol_captures as captures;
        include!("../../tests/support.rs");
    }

    fn entries(input: &[u8]) -> Vec<Entry> {
        let mut reader=Reader::new(input,64 << 20).unwrap();
        std::iter::from_fn(||reader.next().transpose()).collect::<io::Result<Vec<_>>>().unwrap()
    }

    struct Original(Vec<Entry>);
    impl Side for Original {
        fn step(&mut self,_clock:u64,_event:Option<&Entry>,out:&mut Vec<Entry>)->io::Result<()> {
            out.append(&mut self.0);Ok(())
        }
    }

    fn check(real: &[u8]) {
        let original=entries(real);
        // Flip the last value byte of the first nonempty result, retaining its generated envelope.
        let record=original.iter().position(|e| {
            let Event::Write(bytes,_)=&e.event else { return false };
            let mut c=messages::wire::Cursor::new(bytes);
            match c.bytes().and_then(messages::api::Envelope::decode) {
                Some(messages::api::Envelope::Result(r))=>match r.outcome {
                    messages::api::Outcome::Ok(v)=>!v.is_empty(),messages::api::Outcome::Error(v)=>!v.is_empty(),_=>false,
                },_=>false,
            }
        }).unwrap();
        let Event::Write(bytes,_)=&original[record].event else { unreachable!() };
        let byte=bytes.len()-1;
        let output=super::edit(real,Vec::new(),record,byte).unwrap();
        let mut expected=original.clone();
        let Event::Write(bytes,_)=&mut expected[record].event else { unreachable!() };
        bytes[byte]^=1;
        assert_eq!(entries(&output),expected);
        let writes:Vec<_>=original.iter().filter(|e|matches!(e.event,Event::Write(..))).cloned().collect();
        assert_eq!(replay(real,64 << 20,&mut Original(writes.clone())).unwrap(),Report{records:original.len() as u64,writes:writes.len() as u64});
        assert_eq!(replay(output.as_slice(),64 << 20,&mut Original(writes)).unwrap_err().to_string(),
            format!("invalid capture: replay differs at record {record} on link: wrote envelope"));
        for (record,byte) in [(0,0),(record,usize::MAX),(original.len(),0)] {
            assert!(super::edit(real,Vec::new(),record,byte).is_err());
        }
        eprintln!("certified one-byte result edit: record={record} byte={byte}; replay differs at exactly that record");
    }

    #[test]
    fn logical_result_mutation() { check(&test_capture::surface()); }

    #[test]
    fn external_result_mutation() {
        if let Some(file)=std::env::var_os("DISPATCH_CAPTURE_EDIT_FIXTURE") { check(&std::fs::read(file).unwrap()); }
    }

    #[test]
    fn future_metadata_cannot_be_silently_lost_by_a_rewrite() {
        use trace;
        let (header,mut rows)=trace::read(test_capture::surface().as_slice(),64 << 20).unwrap();
        // Append unknown metadata to a current generated open record.
        rows[0].args.push(40);
        // Its first nonempty result is record4's error string; changing its last byte retains a valid envelope.
        let byte=rows[4].output.len()-1;
        let mut writer=trace::Writer::new(Vec::new(),&header).unwrap();
        for row in rows {writer.push(&row).unwrap();}
        assert_eq!(super::edit(writer.finish().unwrap().as_slice(),Vec::new(),4,byte).unwrap_err().to_string(),
            "record0: unknown, reader older than capture; rewriting would lose record metadata");
    }
}

use dispatch_protocol_captures::{Entry,Event,Reader,Writer};
use std::{fs::{File,OpenOptions},io::{self,Read,Write},os::unix::fs::OpenOptionsExt,process::ExitCode};

fn edit<R:Read,W:Write>(input:R,mut output:W,record:usize,byte:usize)->io::Result<W> {
    let mut reader=Reader::new(input,dispatch_protocol_captures::LIMIT)?;
    let mut writer=Writer::new(Vec::new())?;
    let mut expected=Vec::new();
    let mut found=false;
    for index in 0.. {
        let Some(mut entry)=reader.next()? else { break };
        if !reader.extra().is_empty() {
            return Err(io::Error::other(format!("record{index}: unknown, reader older than capture; rewriting would lose record metadata")));
        }
        if index==record {
            let Entry{event:Event::Write(bytes,_),..}=&mut entry else {
                return Err(io::Error::other("selected record is not a write"));
            };
            let value=bytes.get_mut(byte).ok_or_else(||io::Error::other("byte outside selected write"))?;
            *value^=1;found=true;
        }
        writer.push(&entry)?;
        expected.push((entry,reader.masked()));
    }
    if !found { return Err(io::Error::other("record outside capture")); }
    let bytes=writer.finish()?;
    let mut check=Reader::new(bytes.as_slice(),dispatch_protocol_captures::LIMIT)?;
    for entry in expected {
        if check.next()?.map(|e|(e,check.masked()))!=Some(entry) {
            return Err(io::Error::other("rewrite changes another value or secret marker"));
        }
    }
    if check.next()?.is_some() { return Err(io::Error::other("rewrite adds records")); }
    output.write_all(&bytes)?;
    Ok(output)
}

fn main()->ExitCode {
    let run=||->io::Result<()> {
        let args:Vec<_>=std::env::args_os().skip(1).collect();
        let usage=||io::Error::other("usage: capture-edit SOURCE DEST RECORD BYTE [--apply] (zero-based; XOR one byte with1)");
        let apply=args.len()==5 && args[4]=="--apply";
        if args.len()!=4 && !apply { return Err(usage()); }
        let number=|i:usize|args[i].to_str().and_then(|s|s.parse::<usize>().ok()).ok_or_else(usage);
        let (record,byte)=(number(2)?,number(3)?);
        // Validate the whole rewrite before creating a destination; dry-run never opens it.
        let bytes=edit(File::open(&args[0])?,Vec::new(),record,byte)?;
        println!("write record={record} byte={byte}: XOR1; {}",if apply { "rewriting through Reader/Writer" } else { "dry-run; add --apply to create DEST" });
        if apply {
            let mut output=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&args[1])?;
            output.write_all(&bytes)?;output.sync_all()?;
        }
        Ok(())
    };
    match run() { Ok(())=>ExitCode::SUCCESS,Err(e)=>{ eprintln!("capture-edit: {e}");ExitCode::FAILURE } }
}
