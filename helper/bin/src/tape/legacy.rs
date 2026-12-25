//! Captures from helpers before the SSH discovery split (the b958041d8 corpus): one `processes` row on `mux/<n>/ssh`
//! answered both the panes' terminals and the processes on them (args: the panes; output: `[terminals, processes]`).
//! The helper now asks them apart (parts/mux.rs `discover`): `terminals` of the panes, then `processes` of those
//! terminals only when what could change them did. A replay serves such a row as the two rows asked now, the same
//! recorded values; its `processes` row may be left (the helper keeps its last walk), and a whole row that repeats the
//! one before it on its section may be left too. Those helpers also looked for the panes' launchers
//! (`ssh/find` `sockets`) after every walk; the helper now looks when the panes' foreground changed, a socket appeared
//! or one refused (parts/ssh.rs `find`), so a look that repeats the one before it (same answer) may be left too. This
//! bridge goes once the replay baseline is past it.
use captures::trace::Record;
use std::collections::{BTreeMap, BTreeSet};

/// Splits the fused rows of sections that never ask `terminals`; returns the indices (after the split) of the rows a
/// replay may leave (a repeated walk's `processes`, a repeated launcher look), with the rows' passes kept beside them.
pub fn split(records: &mut Vec<Record>, passes: &mut Vec<usize>) -> BTreeSet<usize> {
    let current = records.iter().filter(|row| row.op == "terminals").map(|row| row.section.clone()).collect::<BTreeSet<_>>();
    let mut elidable = BTreeSet::new();
    if !records.iter().any(|row| discovery(&row.section) && row.op == "processes" && !current.contains(&row.section)) { return elidable }
    let (mut rows, mut at) = (Vec::with_capacity(records.len()), Vec::with_capacity(passes.len()));
    let mut fused_last = BTreeMap::<String, (Vec<u8>, Vec<u8>)>::new();
    for (row, pass) in std::mem::take(records).into_iter().zip(std::mem::take(passes)) {
        let parts = (discovery(&row.section) && row.op == "processes" && !current.contains(&row.section)).then(|| fused(&row)).flatten();
        let Some((terminals, args, processes)) = parts else { rows.push(row); at.push(pass); continue };
        // Those helpers walked the processes at every sample; the helper now walks again only once what could change
        // them did (parts/mux.rs `walked`: the terminals, a pane's foreground job, an owned pane's programs), keeping
        // its last walk otherwise, so any walk of theirs may be one it leaves.
        elidable.insert(rows.len() + 1);
        // The same panes and terminals: a process-only change does not invalidate the producer's terminal scan.
        let whole = (row.args.clone(), terminals.clone());
        if fused_last.get(&row.section) == Some(&whole) { elidable.insert(rows.len()); }
        fused_last.insert(row.section.clone(), whole);
        rows.push(Record { op: "terminals".into(), output: terminals, ..row.clone() });
        rows.push(Record { args, output: processes, ..row });
        at.extend([pass, pass]);
    }
    *records = rows; *passes = at;
    elidable.extend(repeats(records, "ssh/find"));
    // Before verified shells were cached, every walk re-read the same full physical check. Only a successful
    // observation identical to this request's previous one may be left; new identities and changed facts stay exact.
    let mut observations = BTreeMap::new();
    for (index, row) in records.iter().enumerate() {
        let physical = row.section.strip_prefix("mux/").and_then(|s|s.split_once("/physical/"))
            .is_some_and(|(mux,pane)| !mux.is_empty() && !pane.is_empty() && mux.bytes().chain(pane.bytes()).all(|b|b.is_ascii_digit()));
        if !physical || !matches!(row.op.as_str(),"uid"|"process") {continue}
        let key = (&row.section,&row.op,&row.args);
        let previous = observations.insert(key,(&row.output,row.error));
        if row.error.is_none() && previous == Some((&row.output,None)) {elidable.insert(index);}
    }
    elidable
}

/// The rows of `section` that repeat the one before them there: the same question with the same answer.
fn repeats<'a>(records: &'a [Record], section: &'a str) -> impl Iterator<Item = usize> + 'a {
    let mut last = None;
    records.iter().enumerate().filter(move |(_, row)| row.section == section).filter_map(move |(index, row)| {
        let asked = Some((&row.op, &row.args, &row.output, row.error));
        let repeat = last == asked;
        last = asked;
        repeat.then_some(index)
    })
}

/// `mux/<n>/ssh`: a mux part's SSH discovery.
fn discovery(section: &str) -> bool {
    section.strip_prefix("mux/").and_then(|rest| rest.strip_suffix("/ssh")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A successful fused row's terminals answer, the `processes` arguments the helper asks of them (their ttys, in
/// order, once each), and its processes answer: each rebuilt as the helper encodes it. None when it is not that shape.
fn fused(row: &Record) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    use crate::value::{self, View};
    if row.error.is_some() { return None }
    let owned = value::read(&row.output).ok()?;
    let mut parts = value::view(&owned).array()?;
    let (terminals, processes) = (parts.next()?, parts.next()?);
    if parts.next().is_some() { return None }
    let terminals = terminals.array()?.map(|pair| {
        let mut pair = pair.array()?;
        let found = (pair.next()?.unsigned()?, pair.next()?.unsigned()?);
        pair.next().is_none().then_some(found)
    }).collect::<Option<Vec<_>>>()?;
    let processes = processes.array()?.map(View::bytes).collect::<Option<Vec<_>>>()?;
    let ttys = terminals.iter().map(|(_, tty)| *tty).collect::<BTreeSet<_>>();
    Some((
        value::list(terminals.iter().map(|(id, tty)| value::list(vec![value::unsigned(*id), value::unsigned(*tty)])).collect()).encoded(),
        value::list(ttys.into_iter().map(value::unsigned).collect()).encoded(),
        value::list(processes.into_iter().map(value::bytes).collect()).encoded(),
    ))
}

/// Captures from helpers before a terminal's foreground job was read only once it changed (native.rs `seen`): those
/// read it at every sample (`native/pty/<n>/foreground`, its `group` first) without asking the terminal's `group` on
/// its own section first, which the helper now does in the same pass before any such read; they asked that `group`
/// only for an answer to its program (native.rs `answer`). A replay serves such a `group` where its row is next, and
/// otherwise answers it as not known, so the helper samples every time, as they did.
///
/// Captures from helpers before a mux sample looked up its pane's foreground leader (parts/mux.rs `observed.identity`:
/// `process`, `uid`, `process` of the leader on `mux/<n>/physical/<n>`, in the sample's pass) end each sample there
/// with the pane: no `uid` row follows a `process` row of its pass. A replay serves such a section's `process` where
/// its row is next, and otherwise answers it as not known, so the job's leader stays unknown, as it was. Those helpers
/// (before 851bad726) also checked a tmux pane in full at every sample; a sample of a shell the helper verified before
/// is served from that check (tape.rs `verified`).
///
/// Captures from helpers before those of a host took turns to type into an agent (parts/chat/backend.rs `turn`:
/// `chat/typing` `take`) have none of those rows: it is answered as not known, and the helper types as if alone.
pub fn unasked(records: &[Record], passes: &[usize]) -> BTreeSet<(String, String)> {
    let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    let pty = |section: &str| section.strip_prefix("native/pty/").is_some_and(number);
    let physical = |section: &str| section.strip_prefix("mux/").and_then(|rest| rest.split_once("/physical/")).is_some_and(|(n, pane)| number(n) && number(pane));
    let mut asked = BTreeMap::<&str, usize>::new();
    let mut unasked = BTreeSet::new();
    if !records.iter().any(|row| row.section == "chat/typing") { unasked.insert(("chat/typing".to_owned(), "take".to_owned())); }
    let (mut last, mut looked) = (BTreeMap::<&str, (&str, usize)>::new(), BTreeSet::<&str>::new());
    for (row, pass) in records.iter().zip(passes).filter(|(row, _)| physical(&row.section)) {
        if row.op == "uid" && last.get(row.section.as_str()) == Some(&("process", *pass)) { looked.insert(&row.section); }
        last.insert(&row.section, (&row.op, *pass));
    }
    unasked.extend(last.into_keys().filter(|section| !looked.contains(section)).map(|section| (section.to_owned(), "process".to_owned())));
    for (row, pass) in records.iter().zip(passes) {
        if row.op != "group" { continue }
        if pty(&row.section) { asked.insert(&row.section, *pass); continue }
        if let Some(terminal) = row.section.strip_suffix("/foreground").filter(|s| pty(s)) && asked.get(terminal) != Some(pass) {
            unasked.insert((terminal.to_owned(), "group".to_owned()));
        }
    }
    unasked
}

/// Captures from those same helpers (before native.rs `seen`) also asked whether a shown terminal was idle
/// (`native/idle` `request`, then its `complete`) at every sample; the helper now asks again only once the terminal
/// changed (native.rs `inspect`: its screen, job or process), so it leaves the inspections of an unchanged one.
pub fn resampled(unasked: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    if unasked.iter().all(|(section, _)| section == "chat/typing") { BTreeSet::new() } else { BTreeSet::from(["native/idle".to_owned()]) }
}
