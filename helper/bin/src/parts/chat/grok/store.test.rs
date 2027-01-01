//! Databases made by the system's own `sqlite3`, and the program that has one open played by a second one.
use super::*;
use std::{fs::File, io::Write as _, path::{Path, PathBuf}, process::{Command, Stdio}};

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("dispatch-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }
    fn path(&self) -> PathBuf { self.0.join("session.sqlite") }
}
impl Drop for Folder { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

/// sqlite3 with a database open, as Grok has its own.
struct Open(std::process::Child);
impl Open {
    fn new(path: &Path) -> Option<Self> {
        Command::new("sqlite3").arg(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok().map(Self)
    }
    fn run(&mut self, sql: &str) {
        use std::io::{BufRead, BufReader};
        writeln!(self.0.stdin.as_mut().unwrap(), "{sql}\n.print done").unwrap();
        for line in BufReader::new(self.0.stdout.as_mut().unwrap()).lines() {
            if line.unwrap() == "done" { return }
        }
        panic!("sqlite3 ended: {sql}");
    }
}
impl Drop for Open { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

const TABLES: &str = "PRAGMA journal_mode=WAL; CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB); \
    CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);";

fn get(path: &Path, index: Log, keys: &[&str]) -> (Vec<Option<String>>, bool, Log) {
    let file = File::open(path).unwrap();
    let log = File::open(path.with_extension("sqlite-wal")).ok();
    let store = Store::open(&file, log.as_ref().map(|log| log as &dyn Source), index).unwrap();
    let table = store.table("cursorDiskKV").unwrap();
    let values = keys.iter().map(|key| store.get(table, key).unwrap().map(|value| String::from_utf8(value).unwrap())).collect();
    let (same, index) = store.unchanged().unwrap();
    (values, same, index)
}

#[test]
fn values_are_found_in_the_log_and_in_the_file() {
    let folder = Folder::new("values");
    let Some(mut open) = Open::new(&folder.path()) else { return println!("no sqlite3 here") };
    open.run(TABLES);
    // Enough for a tree of several levels, and a value of many pages.
    open.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<3000) INSERT INTO cursorDiskKV SELECT 'agentKv:blob:'||printf('%064d',i*7919%3001), 'value '||i FROM n;");
    open.run("INSERT INTO cursorDiskKV VALUES('long', replace(hex(zeroblob(50000)),'0','x')), ('empty', ''), ('none', NULL);");
    let key = |i: u32| format!("agentKv:blob:{:064}", i * 7919 % 3001);
    let keys = [key(1), key(1500), key(3000), "long".into(), "empty".into(), "absent".into()];
    let keys = keys.iter().map(String::as_str).collect::<Vec<_>>();
    let all = vec![Some("value 1".into()), Some("value 1500".into()), Some("value 3000".into()), Some("x".repeat(100_000)), Some(String::new()), None];
    let (found, same, index) = get(&folder.path(), Log::default(), &keys);
    assert_eq!((found, same), (all.clone(), true));
    // A change that is not committed is nobody's yet; one that is is read from where the log was left.
    open.run(&format!("BEGIN; UPDATE cursorDiskKV SET value='changed' WHERE key='{}';", keys[0]));
    assert_eq!(get(&folder.path(), index.clone(), &keys[..1]).0, [Some("value 1".into())]);
    open.run("COMMIT;");
    let (found, _, index) = get(&folder.path(), index, &keys[..2]);
    assert_eq!(found, [Some("changed".into()), Some("value 1500".into())]);
    // Moved to the file, and a log begun again.
    open.run("PRAGMA wal_checkpoint(TRUNCATE);");
    assert_eq!(get(&folder.path(), index.clone(), &keys[1..]).0, all[1..]);
    open.run(&format!("DELETE FROM cursorDiskKV WHERE key='{}';", keys[1]));
    assert_eq!(get(&folder.path(), index, &keys[1..3]).0, [None, Some("value 3000".into())]);
}

#[test]
fn a_page_moved_while_it_is_read_is_noticed() {
    let folder = Folder::new("moved");
    let Some(mut open) = Open::new(&folder.path()) else { return println!("no sqlite3 here") };
    open.run(TABLES);
    open.run("INSERT INTO cursorDiskKV VALUES('a','one'); PRAGMA wal_checkpoint(TRUNCATE);");
    let (path, log) = (folder.path(), folder.path().with_extension("sqlite-wal"));
    for (change, same) in [("SELECT 1;", true), ("UPDATE cursorDiskKV SET value='two' WHERE key='a';", false)] {
        let (file, log) = (File::open(&path).unwrap(), File::open(&log).ok());
        let store = Store::open(&file, log.as_ref().map(|log| log as &dyn Source), Log::default()).unwrap();
        assert!(store.get(store.table("cursorDiskKV").unwrap(), "a").unwrap().is_some());
        open.run(change);
        assert_eq!(store.unchanged().unwrap().0, same, "{change}");
    }
}

/// Read all the while a writer commits, spills its changes before it does, and moves its log: each read is one state, never
/// an older one than the last, and the newest once the writer is done.
#[test]
fn reads_keep_up_with_a_writer() {
    let folder = Folder::new("writer");
    let Some(mut open) = Open::new(&folder.path()) else { return println!("no sqlite3 here") };
    open.run(TABLES);
    open.run("PRAGMA cache_size=5; PRAGMA wal_autocheckpoint=40; INSERT INTO cursorDiskKV VALUES('a','0'),('b','0');");
    let path = folder.path();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = { let done = done.clone(); std::thread::spawn(move || {
        for n in 1..=400 {
            open.run(&format!("BEGIN; UPDATE cursorDiskKV SET value='{n}' WHERE key='a'; WITH RECURSIVE i(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM i WHERE x<30) \
                INSERT INTO cursorDiskKV SELECT 'k'||((x*{n})%200), hex(zeroblob(600)) FROM i; UPDATE cursorDiskKV SET value='{n}' WHERE key='b'; COMMIT;"));
        }
        done.store(true, std::sync::atomic::Ordering::Release);
        open
    }) };
    let (mut index, mut last, mut reads) = (Log::default(), 0, 0);
    loop {
        let ended = done.load(std::sync::atomic::Ordering::Acquire);
        let (file, log) = (File::open(&path).unwrap(), File::open(path.with_extension("sqlite-wal")).ok());
        let read = || -> io::Result<(Vec<i32>, bool, Log)> {
            let store = Store::open(&file, log.as_ref().map(|log| log as &dyn Source), index.clone())?;
            let table = store.table("cursorDiskKV")?;
            let values = ["a", "b"].map(|key| store.get(table, key)).into_iter().collect::<io::Result<Vec<_>>>()?;
            let (same, log) = store.unchanged()?;
            Ok((values.into_iter().flatten().filter_map(|value| String::from_utf8(value).ok()?.parse().ok()).collect(), same, log))
        };
        match read() {
            Ok((values, true, log)) => {
                assert!(values.len() == 2 && values[0] == values[1] && values[0] >= last, "{values:?} after {last}");
                (last, index, reads) = (values[0], log, reads + 1);
            }
            Ok((_, false, log)) => index = log,
            Err(_) => index = Log::default(),
        }
        if ended && last == 400 { break }
        assert!(!ended || reads < 1_000_000);
    }
    drop(writer.join());
    assert!(reads > 20, "{reads}");
}

/// Nothing of another program's file is trusted: every cut and every wrong byte is an error or a miss, never a panic.
#[test]
fn a_damaged_file_is_refused() {
    let folder = Folder::new("damaged");
    let Some(mut open) = Open::new(&folder.path()) else { return println!("no sqlite3 here") };
    open.run(TABLES);
    open.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<200) INSERT INTO cursorDiskKV SELECT 'k'||i, printf('%0900d',i) FROM n; PRAGMA wal_checkpoint(TRUNCATE);");
    drop(open);
    let whole = std::fs::read(folder.path()).unwrap();
    let broken = folder.0.join("broken");
    let mut state = 1u64;
    for round in 0..3000usize {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let mut bytes = whole.clone();
        if round % 5 == 0 { bytes.truncate((state >> 20) as usize % whole.len()) } else {
            for shift in 0..4 { let at = (state.rotate_left(shift * 13) >> 16) as usize % whole.len(); bytes[at] = (state >> (shift * 8)) as u8; }
        }
        std::fs::write(&broken, &bytes).unwrap();
        let file = File::open(&broken).unwrap();
        let Ok(store) = Store::open(&file, None, Log::default()) else { continue };
        let Ok(table) = store.table("cursorDiskKV") else { continue };
        for key in ["k1", "k99", "k200", "absent"] { let _ = store.get(table, key); }
    }
    for text in ["", "not a database", &"x".repeat(5000)] {
        std::fs::write(&broken, text).unwrap();
        assert!(Store::open(&File::open(&broken).unwrap(), None, Log::default()).is_err());
    }
}
