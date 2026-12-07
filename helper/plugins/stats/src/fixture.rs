//! The recorded stats reads (fixtures/reads.txt, generate.py) as the part sends them: this crate's tests and the
//! helper's stats part tests read them.
use messages::api::{StatsAmount, StatsDisk, StatsProcess, StatsProcesses, StatsSample, notify};
use std::str::FromStr;

/// A value as the helper's capture tool prints it (fixtures/reads.txt).
#[derive(Debug)]
enum Printed { Atom(String), Text(String), List(Vec<Printed>), Map(Vec<(String, Printed)>) }

impl Printed {
    /// Reads one value off the front of `s`.
    fn parse(s: &mut &str) -> Self {
        *s = s.trim_start_matches([' ', ',']);
        let open = s.as_bytes()[0];
        if open == b'"' {
            let end = s[1..].find('"').unwrap() + 1;
            let text = s[1..end].to_owned();
            assert!(!text.contains('\\'), "the recorded strings have no escapes: {text}");
            *s = &s[end + 1..];
            return Self::Text(text);
        }
        if open != b'[' && open != b'{' {
            let end = s.find([',', ']', '}']).unwrap_or(s.len());
            let atom = s[..end].to_owned();
            *s = &s[end..];
            return Self::Atom(atom);
        }
        *s = &s[1..];
        let mut items = Vec::new();
        loop {
            *s = s.trim_start_matches([' ', ',']);
            if s.starts_with([']', '}']) { *s = &s[1..]; break }
            let key = (open == b'{').then(|| { let (key, rest) = s.split_once(": ").unwrap(); *s = rest; key.to_owned() });
            items.push((key, Self::parse(s)));
        }
        if open == b'[' { Self::List(items.into_iter().map(|(_, v)| v).collect()) } else { Self::Map(items.into_iter().map(|(k, v)| (k.unwrap(), v)).collect()) }
    }
    fn get(&self, key: &str) -> &Self {
        let Self::Map(fields) = self else { panic!("not a map: {self:?}") };
        &fields.iter().find(|(name, _)| name == key).unwrap_or_else(|| panic!("no {key}: {self:?}")).1
    }
    fn list(&self) -> &[Self] { let Self::List(items) = self else { panic!("not a list: {self:?}") }; items }
    fn text(&self) -> String { let Self::Text(text) = self else { panic!("not a string: {self:?}") }; text.clone() }
    fn num<T: FromStr<Err: std::fmt::Debug>>(&self) -> T { let Self::Atom(atom) = self else { panic!("not an atom: {self:?}") }; atom.parse().unwrap() }
    fn opt(&self) -> Option<&Self> { (!matches!(self, Self::Atom(atom) if atom == "null")).then_some(self) }
    fn floats(&self) -> Vec<f64> { self.list().iter().map(Self::num).collect() }
    fn amount(&self) -> Option<StatsAmount> { self.opt().map(|p| StatsAmount { total: p.list()[0].num(), used: p.list()[1].num() }) }
}

/// The recorded reads, by recording (each headed by a `#` line), in recording order, as the part sends them: what the
/// app draws of each (the 1-minute load, the first disk).
pub fn recorded() -> Vec<Vec<notify::Stats>> {
    let mut recordings: Vec<Vec<notify::Stats>> = Vec::new();
    for line in include_str!("../fixtures/reads.txt").lines() {
        if line.starts_with('#') { recordings.push(Vec::new()); continue }
        let (method, mut rest) = line.split_once(' ').unwrap();
        let p = Printed::parse(&mut rest);
        let value = match method {
            "stats.sample" => notify::Stats::Sample(StatsSample {
                cpu: p.get("cpu").opt().map(Printed::num),
                load: p.get("load").floats().first().copied(),
                memory: p.get("memory").amount(),
                cores: p.get("cores").floats(),
                // The recordings are an older producer's: none of the later fields.
                ..Default::default()
            }),
            "stats.processes" => notify::Stats::Processes(StatsProcesses {
                rows: p.list()[0].list().iter().map(|row| StatsProcess {
                    pid: row.get("pid").num(),
                    name: row.get("name").text(),
                    cpu: row.get("cpu").opt().map(Printed::num),
                    rss: row.get("rss").opt().map(Printed::num),
                }).collect(),
                truncated: p.list()[1].num(),
            }),
            "stats.disks" => {
                let disk = &p.list()[0];
                notify::Stats::Disk(StatsDisk { total: disk.get("total").num(), available: disk.get("available").num(), volumes: None })
            }
            other => unreachable!("fixtures hold only stats reads: {other}"),
        };
        recordings.last_mut().expect("reads.txt starts with its first recording").push(value);
    }
    recordings
}
