use helper::parts::files::source::{self, Io};
use std::{fs, path::PathBuf};

/// The live helper factory and harness observer share the exact same file boundary and finalization contract.
#[test]
fn ordinary_capture_provider_retains_real_file_observations() {
    let root = std::env::temp_dir().join(format!("netreplay-provider-{}",std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("input");
    let expected = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    fs::write(&path,&expected).unwrap();
    let tape = helper::tape::Tape::record();
    let io = source::configured(&tape);
    io.clock(0);
    let mut actual = vec![0;expected.len()];
    let size = { let file = io.open(("test/case",0),&path).unwrap(); state::Source::read_at(&*file,&mut actual,0).unwrap() };
    io.finish().unwrap();
    fs::remove_file(&path).unwrap();
    let replay = super::source::Files::replay(tape.take(),&root.join("spool"),false).unwrap();
    let mut again = vec![0;expected.len()];
    let copied = { let file = replay.open(("test/case",0),&path).unwrap(); state::Source::read_at(&*file,&mut again,0).unwrap() };
    replay.finish().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!((size,actual,copied,again),(expected.len(),expected.to_vec(),expected.len(),expected.to_vec()));
}
