use super::source::Files;
use helper::tape::{Tape, read};
use helper::parts::files::source::Io;
use state::{Disk, Notify, Recovery, Source};
use std::{fs, path::PathBuf};

fn root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("netreplay-source-{}-{name}", std::process::id()));
    assert!(!root.exists());
    fs::create_dir(&root).unwrap();
    root
}

#[test]
fn source_contract_preserves_the_observed_job_delay_after_a_delayed_call() {
    let root = root("jobs");
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    let queued = io.job(7, false, 10).unwrap();
    let ready = io.job(7, true, 75).unwrap();
    io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    let replay = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join("exact"), false).unwrap();
    let due = replay.job(7, false, 100).unwrap();
    let done = replay.job(7, true, 165).unwrap();
    replay.finish().unwrap();
    assert_eq!((queued, ready, due, done), (None, None, Some(165), None));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_contract_same_clock_completion_keeps_its_observed_pass() {
    let root = root("passes");
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    io.clock(0);io.job(7,false,0).unwrap();
    io.clock(0);io.job(7,true,0).unwrap();io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    let replay = Files::replay(read(&root.join("io.rpl.zst")).unwrap(),&root.join("exact"),false).unwrap();
    replay.clock(0);let queued = replay.job(7,false,0).unwrap();
    let early = replay.job(7,true,0).unwrap();
    replay.clock(0);let ready = replay.job(7,true,0).unwrap();
    replay.finish().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!((queued,early,ready),(Some(0),Some(0),None));
}

#[test]
fn source_contract_replays_real_reads_and_extra_stable_retransmissions() {
    let root = root("stable");
    let path = root.join("source");
    fs::write(&path, (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>()).unwrap();
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    let file = io.open(("test/source",0),&path).unwrap();
    let metadata = file.metadata().unwrap();
    let mut disk = Disk::default();
    disk.range(file, 0, u64::MAX, Recovery::Ask).unwrap();
    let expected: Vec<_> = std::iter::once(Some(disk.announce(7))).chain((0..disk.len()).map(|i| disk.chunk(7, i).unwrap())).collect();
    drop(disk);
    io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    fs::remove_file(&path).unwrap();
    for stable in [false, true] {
        let io = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join(if stable { "model" } else { "exact" }), stable).unwrap();
        let file = io.open(("test/source",0),&path).unwrap();
        let actual = file.metadata().unwrap();
        let mut disk = Disk::default();
        disk.range(file, 0, u64::MAX, Recovery::Ask).unwrap();
        let chunks: Vec<_> = std::iter::once(Some(disk.announce(7))).chain((0..disk.len()).map(|i| disk.chunk(7, i).unwrap())).collect();
        assert_eq!((actual, &chunks), (metadata.clone(), &expected));
        if stable {
            let again: Vec<_> = (0..disk.len()).map(|i| disk.chunk(7, i).unwrap()).collect();
            assert_eq!(again, expected[1..]);
        }
        drop(disk);
        io.finish().unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_contract_keeps_later_changes_and_refuses_a_stable_model() {
    use std::os::unix::fs::FileExt;
    let root = root("changed");
    let path = root.join("source");
    let bytes = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    fs::write(&path, &bytes).unwrap();
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    let file = io.open(("test/source",0),&path).unwrap();
    let mut disk = Disk::default();
    disk.range(file, 0, u64::MAX, Recovery::Ask).unwrap();
    fs::File::options().write(true).open(&path).unwrap().write_all_at(&[bytes[0] ^ 1], 0).unwrap();
    assert_eq!(disk.chunk(7, 0).unwrap(), None);
    drop(disk);
    io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    fs::remove_file(&path).unwrap();
    let replay = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join("exact"), false).unwrap();
    let mut disk = Disk::default();
    disk.range(replay.open(("test/source",0),&path).unwrap(), 0, u64::MAX, Recovery::Ask).unwrap();
    assert_eq!(disk.chunk(7, 0).unwrap(), None);
    drop(disk);
    replay.finish().unwrap();
    let failed = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join("model"), true).err().unwrap();
    assert_eq!(failed.kind(), std::io::ErrorKind::Unsupported);
    fs::remove_dir_all(root).unwrap();
}

/// Read-cache answers are the recorded ones in a replay, whatever its own cache (in its scratch) answers: the work
/// still runs there, so an entry to fill has its data.
#[test]
fn source_contract_replays_cache_answers_whatever_the_replay_cache_holds() {
    let root = root("cache");
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    let ready = PathBuf::from("/private/tmp/home/.dispatch/cache/ready");
    let recorded = [io.cache("cache/0", "cache.begin", b"ready", &mut || Ok(Some(ready.clone()))).unwrap(),
        io.cache("cache/0", "cache.begin", b"fill", &mut || Ok(None)).unwrap()];
    let place = io.place(&root.join("cache"));
    io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    let replay = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join("exact"), false).unwrap();
    let mut ran = Vec::new();
    let replayed = [replay.cache("cache/0", "cache.begin", b"ready", &mut || { ran.push("ready"); Ok(None) }).unwrap(),
        replay.cache("cache/0", "cache.begin", b"fill", &mut || { ran.push("fill"); Ok(None) }).unwrap()];
    let other = replay.cache("cache/0", "cache.begin", b"other", &mut || Ok(None)).err().map(|e| e.to_string());
    let scratch = replay.place(&root.join("cache"));
    fs::remove_dir_all(&root).unwrap();
    assert_eq!((recorded.clone(), place, replayed, ran, scratch, other.is_some()),
        ([Some(ready), None], root.join("cache"), recorded, vec!["ready", "fill"], root.join("exact/cache"), true));
}

/// A failed observation replays as the same error: its kind, number and text (a missing source file stays NotFound, so
/// the files part answers as it did live).
#[test]
fn source_contract_replays_a_failure_as_the_same_error() {
    let root = root("failure");
    let tape = Tape::record();
    let io = Files::record(tape.clone());
    let missing = root.join("missing");
    let live = io.open(("test/source",0),&missing).err().unwrap();
    io.finish().unwrap(); tape.save(&root.join("io.rpl.zst")).unwrap();
    let replay = Files::replay(read(&root.join("io.rpl.zst")).unwrap(), &root.join("exact"), false).unwrap();
    let replayed = replay.open(("test/source",0),&missing).err().unwrap();
    replay.finish().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!((replayed.kind(), replayed.raw_os_error(), replayed.to_string()), (live.kind(), live.raw_os_error(), live.to_string()));
}
