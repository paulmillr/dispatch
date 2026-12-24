//! A capture's records replayed section by section: each section (one stream of I/O: a System effect, a link, a file)
//! hands back its own recorded rows in order. System's replay (file/replay.rs) and the helper's tape share it, so a replay
//! that asks for something other than what was recorded is worded the same everywhere (the replay tools classify it).
use captures::trace::Record;
use std::{collections::{BTreeMap, VecDeque}, io};

/// Each section's rows not replayed yet: indices into the records they were made from, in record order.
#[derive(Debug, Default)]
pub struct Sections(BTreeMap<String, VecDeque<usize>>);

impl Sections {
    pub fn new(records: &[Record]) -> Self {
        let mut sections = Self::default();
        records.iter().enumerate().for_each(|(index, record)| sections.push(&record.section, index));
        sections
    }

    /// A later record of `section`, after the rows it has.
    pub fn push(&mut self, section: &str, index: usize) {
        self.0.entry(section.into()).or_default().push_back(index);
    }

    /// `section`'s next row, without taking it.
    pub fn front(&self, section: &str) -> Option<usize> {
        self.0.get(section).and_then(|rows| rows.front()).copied()
    }

    /// `section`'s rows not replayed yet, in their order.
    pub fn rows(&self, section: &str) -> impl Iterator<Item = usize> + '_ {
        self.0.get(section).into_iter().flatten().copied()
    }

    /// Takes `section`'s next row.
    pub fn pop(&mut self, section: &str) -> Option<usize> {
        self.0.get_mut(section).and_then(VecDeque::pop_front)
    }

    /// Every section that has rows left, with its next one.
    pub fn heads(&self) -> impl Iterator<Item = (&String, usize)> {
        self.0.iter().filter_map(|(section, rows)| Some((section, *rows.front()?)))
    }

    /// Keeps only the rows `keep` accepts.
    pub fn retain(&mut self, mut keep: impl FnMut(usize) -> bool) {
        self.0.values_mut().for_each(|rows| rows.retain(|&index| keep(index)));
    }

    /// The first section with rows left: its next row and how many it has.
    pub fn left(&self) -> Option<(&String, usize, usize)> {
        self.0.iter().find_map(|(section, rows)| Some((section, *rows.front()?, rows.len())))
    }

    /// A finished replay consumed every row: else the first section with rows left.
    pub fn finish(&self, records: &[Record]) -> io::Result<()> {
        let Some((section, index, remaining)) = self.left() else { return Ok(()) };
        Err(io::Error::new(io::ErrorKind::InvalidData, format!("unconsumed: {section} {} record={index} remaining={remaining}", records[index].op)))
    }
}

/// `record` (record `index` of the capture), taken by a replay that asked `section` for `op` with `args`: the
/// divergence when it is another operation or has other arguments.
pub fn check(index: usize, record: &Record, section: &str, op: &str, args: &[u8]) -> io::Result<()> {
    if record.op == op && record.args == args { return Ok(()) }
    Err(io::Error::new(io::ErrorKind::InvalidData, format!(
        "invalid file capture: record {index} on {section}: expected {}, got {op}; arguments match: {}", record.op, record.args == args)))
}

