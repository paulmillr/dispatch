//! `capture store STAGE REPLAYS [--failed]`: a capture run's cases into the corpus, upstream's command (test/scrub.py
//! calls it after `capture replace`).
use super::tools::files;
use codegen::json::Json;
use std::{collections::BTreeMap, fs, io::{self, Write}, path::Path};

#[cfg(test)]
#[path = "store.test.rs"]
mod tests;

/// The passed cases of STAGE (its cases.jsonl `end` events; tests.json names each class's file) into
/// REPLAYS/<file>/<test>/, their captures and collection.json copied as recorded (the app replays a case by its
/// link-<pid>-0 app journal, by name). A case goes in once: one already in the corpus stays as it is. A case whose
/// captures do not all read completely, or that has no app journal, stays out. `failed`: failed cases too, as recorded
/// (they reproduce their failure). Writes one line per case left out and a summary; false: a case to store stayed out.
pub(super) fn store(stage: &Path, replays: &Path, failed: bool, out: &mut impl Write) -> io::Result<bool> {
    let json = |name: &str| fs::read_to_string(stage.join(name));
    let classes = Json::parse(&json("tests.json")?).map_err(io::Error::other)?;
    let mut outcomes: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    for line in json("cases.jsonl")?.lines().filter(|line| !line.trim().is_empty()) {
        let event = Json::parse(line).map_err(io::Error::other)?;
        if event.get("event").and_then(Json::text) != Some("end") { continue }
        let (Some(case), Some(outcome)) = (event.get("case").and_then(Json::text), event.get("outcome").and_then(Json::text)) else { continue };
        outcomes.entry(case.into()).or_default().push(outcome == "passed");
    }
    let journal = |name: &str| name.starts_with("link-") && name.ends_with("-0.rpl.zst");
    let (mut complete, mut placed, mut present) = (true, 0, 0);
    for (case, passes) in &outcomes {
        if !failed && !passes.iter().all(|passed| *passed) { continue }
        let mut parts = case.rsplit('/');
        let (Some(test), Some(class)) = (parts.next(), parts.next()) else { continue };
        let Some(file) = classes.get(class).and_then(Json::text) else {
            writeln!(out, "{case}: not stored, no test file declares {class}")?;
            complete = false;
            continue;
        };
        let (source, target) = (stage.join(file).join(test), replays.join(file).join(test));
        let names = |folder: &Path| -> Vec<String> {
            fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
        };
        if names(&target).iter().any(|name| journal(name)) {
            writeln!(out, "{case}: already in the corpus")?;
            continue;
        }
        // An empty capture: its process ended before recording anything.
        let captures: Vec<_> = files(&source).unwrap_or_default().into_iter().filter(|path| path.metadata().is_ok_and(|m| m.len() > 0)).collect();
        let unread = captures.iter().find(|path| !readable(path));
        let reason = match unread {
            Some(path) => Some(format!("{} does not read completely", path.strip_prefix(&source).unwrap_or(path).display())),
            None if !captures.iter().any(|path| path.file_name().is_some_and(|name| journal(&name.to_string_lossy()))) =>
                Some("no app journal link-*-0.rpl.zst".into()),
            None => None,
        };
        if let Some(reason) = reason {
            writeln!(out, "{case}: not stored ({reason})")?;
            complete = false;
            continue;
        }
        let extra = Some(source.join("collection.json")).filter(|path| path.is_file());
        for path in captures.iter().chain(&extra) {
            let destination = target.join(path.strip_prefix(&source).unwrap_or(path));
            if destination.exists() { present += 1; continue }
            fs::create_dir_all(destination.parent().unwrap_or(&target))?;
            let partial = destination.with_file_name(format!(".{}.partial", std::process::id()));
            fs::copy(path, &partial)?;
            fs::rename(&partial, &destination)?;
            placed += 1;
        }
    }
    writeln!(out, "stored {placed} new files, {present} already present")?;
    Ok(complete)
}

/// Whether every record of the capture at `path` reads: to its footer, or to the cut a process killed while it wrote
/// leaves (the store runs after the run: no process writes any more, and replay ends a cut capture at its cut).
fn readable(path: &Path) -> bool {
    fs::File::open(path).and_then(|file| trace::prefix(file, crate::LIMIT)).is_ok()
}
