use super::*;
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}};



/// Every file under `root` (relative path -> bytes).
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    for _ in 0.. {
        let Some(folder) = folders.pop() else { break };
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { folders.push(path); continue }
            found.insert(path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), fs::read(&path).unwrap());
        }
    }
    found
}

fn write(root: &Path, files: &[(&str, &[u8])]) {
    for (name, bytes) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("capture-store-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

/// A capture run's stage (tests.json, cases.jsonl, each case's folder) into a corpus, as upstream's `capture store`: passed
/// cases whose captures read and hold the app journal (a link-*-0 capture) are copied as recorded, one its process was
/// killed in (its capture cut after whole records) as well; a case already in the corpus, failed, unreadable, without a
/// journal or a declaring file stays out, each said once.
#[test]
fn passed_readable_journaled_cases_enter_the_corpus_once() {
    let source = crate::test_capture::surface();
    let link = source.as_slice();
    let half = &link[..link.len() / 2];
    let root = scratch("cases");
    let (stage, replays) = (root.join("stage"), root.join("replays"));
    let cases = ["AClassTests/testOk passed", "AClassTests/testBad failed", "AClassTests/testCut passed", "AClassTests/testBroken passed", "AClassTests/testPresent passed",
                 "BTests/testNoJournal passed", "CTests/testUndeclared passed"]
        .map(|case| {
            let (name, outcome) = case.split_once(' ').unwrap();
            format!("{{\"case\":\"DispatchTests/{name}\",\"event\":\"start\"}}\n{{\"case\":\"DispatchTests/{name}\",\"event\":\"end\",\"outcome\":\"{outcome}\"}}\n")
        }).concat();
    write(&stage, &[
        ("tests.json", br#"{"AClassTests":"AFile","BTests":"BFile"}"#), ("cases.jsonl", cases.as_bytes()),
        ("AFile/testOk/link-1-0.rpl.zst", link), ("AFile/testOk/collection.json", b"{}"), ("AFile/testOk/helper-7.rpl.zst", b""),
        ("AFile/testBad/link-2-0.rpl.zst", link), ("AFile/testCut/link-4-0.rpl.zst", half),
        ("AFile/testBroken/link-8-0.rpl.zst", b"not a capture"),
        ("AFile/testPresent/link-5-0.rpl.zst", link), ("BFile/testNoJournal/link-3-1.rpl.zst", link),
        ("CFile/testUndeclared/link-6-0.rpl.zst", link),
    ]);
    write(&replays, &[("AFile/testPresent/link-9-0.rpl.zst", b"recorded before")]);
    let mut out = Vec::new();
    let complete = store(&stage, &replays, false, &mut out).unwrap();
    assert_eq!((complete, String::from_utf8(out).unwrap()), (false, [
        "DispatchTests/AClassTests/testBroken: not stored (link-8-0.rpl.zst does not read completely)",
        "DispatchTests/AClassTests/testPresent: already in the corpus",
        "DispatchTests/BTests/testNoJournal: not stored (no app journal link-*-0.rpl.zst)",
        "DispatchTests/CTests/testUndeclared: not stored, no test file declares CTests",
        "stored 3 new files, 0 already present",
        "",
    ].join("\n")));
    assert_eq!(tree(&replays), BTreeMap::from([
        ("AFile/testOk/collection.json".to_string(), b"{}".to_vec()), ("AFile/testOk/link-1-0.rpl.zst".to_string(), link.to_vec()),
        ("AFile/testCut/link-4-0.rpl.zst".to_string(), half.to_vec()),
        ("AFile/testPresent/link-9-0.rpl.zst".to_string(), b"recorded before".to_vec()),
    ]));
    // `failed`: failed cases too, as recorded; what is in the corpus is not written again.
    let mut out = Vec::new();
    let complete = store(&stage, &replays, true, &mut out).unwrap();
    assert_eq!((complete, String::from_utf8(out).unwrap()), (false, [
        "DispatchTests/AClassTests/testBroken: not stored (link-8-0.rpl.zst does not read completely)",
        "DispatchTests/AClassTests/testCut: already in the corpus",
        "DispatchTests/AClassTests/testOk: already in the corpus",
        "DispatchTests/AClassTests/testPresent: already in the corpus",
        "DispatchTests/BTests/testNoJournal: not stored (no app journal link-*-0.rpl.zst)",
        "DispatchTests/CTests/testUndeclared: not stored, no test file declares CTests",
        "stored 1 new files, 0 already present",
        "",
    ].join("\n")));
    assert_eq!(tree(&replays.join("AFile/testBad")), BTreeMap::from([("link-2-0.rpl.zst".to_string(), link.to_vec())]));
    fs::remove_dir_all(&root).unwrap();
}
