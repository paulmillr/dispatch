use super::*;
use trace::Layer;


#[test]
fn metadata_checks_both_layers_and_reports_incomplete_records() {
    let native = crate::test_capture::surface();
    for input in [&native[..]] {
        let (header,rows)=trace::read(input,64 << 20).unwrap();
        let layer=if header.layer==Layer::App {"app"} else {"native"};
        let mut out=Vec::new();assert!(super::check(input,64 << 20,&mut out).unwrap());
        assert_eq!(String::from_utf8(out).unwrap(),format!("{{\"layer\":\"{layer}\",\"wire\":{},\"records\":{},\"complete\":true,\"error\":null}}\n",header.wire,rows.len()));
        let mut writer=trace::Writer::new(Vec::new(),&header).unwrap();
        for row in &rows {writer.push(row).unwrap();}
        let invalid=writer.invalid("fixture").unwrap();
        let mut out=Vec::new();assert!(!super::check(invalid.as_slice(),64 << 20,&mut out).unwrap());
        assert_eq!(String::from_utf8(out).unwrap(),format!("{{\"layer\":\"{layer}\",\"wire\":{},\"records\":{},\"complete\":false,\"error\":\"capture invalid: fixture\"}}\n",header.wire,rows.len()));
    }
    let mut out=Vec::new();assert!(!super::check(&b""[..],64 << 20,&mut out).unwrap());
    assert_eq!(out,b"{\"layer\":null,\"wire\":null,\"records\":0,\"complete\":false,\"error\":\"not a capture: no zstd frame\"}\n");
}

#[test]
fn expansion_retains_the_same_raw_bytes_across_compression_modes() {
    let native = crate::test_capture::surface();
    for input in [&native[..]] {
        let (header,rows)=trace::read(input,64 << 20).unwrap();
        let mut writer=trace::Writer::corpus(Vec::new(),&header).unwrap();
        for row in &rows {writer.push(row).unwrap();}
        let corpus=writer.finish().unwrap();
        let (mut live,mut stored)=(Vec::new(),Vec::new());
        assert_eq!(trace::expand(input,64 << 20,&mut live).unwrap(),trace::expand(corpus.as_slice(),64 << 20,&mut stored).unwrap());
        assert_eq!(live,stored);assert_eq!(&live[4..12],b"DCAPTURE");
        assert!(trace::expand(input,1,io::sink()).is_err());
    }
}

#[test]
fn completed_records_survive_an_unfinished_writer() {
    let native = crate::test_capture::surface();
    for input in [&native[..]] {
        let (header,rows)=trace::read(input,64 << 20).unwrap();
        for count in [0,1,rows.len()/2,rows.len()] {
            let mut bytes=Vec::new();
            {
                let mut writer=trace::Writer::new(&mut bytes,&header).unwrap();
                for row in &rows[..count] {writer.push(row).unwrap();}
            }
            let (mut reader,read)=trace::Reader::new(bytes.as_slice(),64 << 20).unwrap();
            assert_eq!(read,header);
            for row in &rows[..count] {assert_eq!(reader.next().unwrap().as_ref(),Some(row));}
            let error=reader.next().unwrap_err();
            assert_eq!((error.kind(),error.to_string()),(io::ErrorKind::InvalidData,format!("capture cut after record {count}: zstd stream is cut")));
            assert_eq!(trace::expand(bytes.as_slice(),64 << 20,io::sink()).unwrap_err().kind(),io::ErrorKind::InvalidData);
            let mut out=Vec::new();assert!(!super::check(bytes.as_slice(),64 << 20,&mut out).unwrap());
            let layer=if header.layer==Layer::App {"app"} else {"native"};
            assert_eq!(String::from_utf8(out).unwrap(),format!("{{\"layer\":\"{layer}\",\"wire\":{},\"records\":{count},\"complete\":false,\"error\":\"capture cut after record {count}: zstd stream is cut\"}}\n",header.wire));
        }
    }
}

#[test]
fn completed_records_survive_sigkill() {
    let native = crate::test_capture::surface();
    use std::{io::{BufRead,Read,Write},process::{Command,Stdio},os::unix::process::ExitStatusExt};
    let (header,rows)=trace::read(&native[..],64 << 20).unwrap();
    let rows=&rows[..rows.len()/2];assert!(!rows.is_empty());
    if let Some(path)=std::env::var_os("DISPATCH_CAPTURE_TEST_CHILD") {
        let mut writer=trace::Writer::new(File::create_new(path).unwrap(),&header).unwrap();
        for row in rows {writer.push(row).unwrap();}
        let mut ready=std::io::stdout().lock();writeln!(ready,"capture-ready").unwrap();ready.flush().unwrap();drop(ready);
        std::io::stdin().read_exact(&mut [0]).unwrap();
        panic!("parent kills this child after its completed writes");
    }
    let path=std::path::PathBuf::from(std::env::var_os("TMPDIR").expect("test scratch directory"))
        .join(format!("capture-kill-{}.rpl.zst",std::process::id()));
    let mut child=Command::new(std::env::current_exe().unwrap())
        .args(["--exact","tests::completed_records_survive_sigkill","--nocapture"])
        .env("DISPATCH_CAPTURE_TEST_CHILD",&path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut output=std::io::BufReader::new(child.stdout.take().unwrap());let mut ready=false;
    for _ in 0.. {
        let mut line=String::new();if output.read_line(&mut line).unwrap()==0 {break}
        if line.ends_with("capture-ready\n") {ready=true;break}
    }
    assert!(ready,"child completed its writes");child.kill().unwrap();assert_eq!(child.wait().unwrap().signal(),Some(9));
    let bytes=std::fs::read(&path).unwrap();let (mut reader,read)=trace::Reader::new(bytes.as_slice(),64 << 20).unwrap();assert_eq!(read,header);
    for row in rows {assert_eq!(reader.next().unwrap().as_ref(),Some(row));}
    assert_eq!(reader.next().unwrap_err().to_string(),format!("capture cut after record {}: zstd stream is cut",rows.len()));
    std::fs::remove_file(path).unwrap();
}
