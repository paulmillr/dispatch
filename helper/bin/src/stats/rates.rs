//! Counter history and projection into the current generated statistics messages.
use crate::value::{self, View};
use messages::api::{StatsAmount, StatsDisk, StatsProcess, StatsProcesses, StatsSample, StatsVolume, SystemValue, notify};
use std::{collections::{HashMap, HashSet}, io};

struct Cpu { name: String, busy: u64, total: u64, ticks: Option<[u32; 4]> }
type History<T> = Option<(String, f64, T)>;
#[derive(Default)]
pub(super) struct Rates {
    cpu: History<Vec<Cpu>>,
    network: History<Vec<(String, u64, u64)>>,
    processes: History<HashMap<u32, (String, u64)>>,
}
fn invalid() -> io::Error { io::ErrorKind::InvalidData.into() }
/// The most bytes or bytes a second a sample states (what a receiving helper takes: parts/stats.rs `hosted`): a
/// filesystem's statfs may say any size (some FUSE mounts state exabytes), and a counter that jumps any rate.
const MOST: u64 = crate::parts::stats::AMOUNT - 1;
fn number(value: View<'_>, key: &str) -> Option<f64> {
    let value = value.get(key)?;
    value.real().or_else(|| value.unsigned().map(|n| n as f64)).or_else(|| value.signed().map(|n| n as f64)).filter(|n| n.is_finite())
}
fn count(value: View<'_>, key: &str) -> Option<u64> { value.get(key)?.unsigned() }
fn text<'a>(value: View<'a>, key: &str) -> Option<&'a str> { value.get(key)?.string() }
fn safe(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

impl Rates {
    pub fn failed(&mut self, slot: usize, local: bool) {
        if slot == 0 { self.network = None; }
        if !local { match slot { 0 => self.cpu = None, 1 => self.processes = None, _ => {} } }
    }
    pub fn read(&mut self, slot: usize, local: bool, value: &SystemValue) -> io::Result<Vec<notify::Stats>> {
        let value = value::view(value);
        match slot {
            0 => self.host(value, local).map(|v| vec![notify::Stats::Sample(v)]),
            1 => self.processes(value).map(|v| vec![notify::Stats::Processes(v)]),
            2 => {
                let volumes = value.get("disks").and_then(View::array).ok_or_else(invalid)?.map(|row| {
                    Ok(StatsVolume { paths: row.get("paths").and_then(View::array).ok_or_else(invalid)?.map(|v| v.string().map(str::to_owned).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?,
                        identity: text(row,"identity").ok_or_else(invalid)?.into(), total: count(row,"total").ok_or_else(invalid)?.min(MOST), available: count(row,"free").ok_or_else(invalid)?.min(MOST) })
                }).collect::<io::Result<Vec<_>>>()?;
                let (total, available) = volumes.first().map(|v| (v.total,v.available.min(v.total))).unwrap_or_default();
                Ok(vec![notify::Stats::Disk(StatsDisk { total, available, volumes: Some(volumes) })])
            },
            _ => Err(invalid()),
        }
    }
    fn host(&mut self, value: View<'_>, local: bool) -> io::Result<StatsSample> {
        let boot = text(value, "boot").ok_or_else(invalid)?;
        let time = number(value, "monotonic").ok_or_else(invalid)?;
        let mut sample = StatsSample { cpu: None, cores: Vec::new(), received: None, sent: None,
            loads: value.get("load").and_then(View::array).and_then(|rows| rows.map(|v| v.real().filter(|v| v.is_finite())).collect::<Option<Vec<_>>>()).filter(|rows|rows.len()==3),
            swap_total: count(value,"swapTotal"), swap_used: count(value,"swapUsed"), uptime: number(value,"uptime"),
            memory_total: count(value,"memoryTotal"), memory_used: count(value,"memoryUsed"),
            memory: count(value, "memoryTotal").zip(count(value, "memoryUsed")).map(|(total, used)| StatsAmount { total, used }),
            load: value.get("load").and_then(View::array).and_then(|mut values| values.next()).and_then(View::real),
        };
        let network = value.get("network").and_then(View::array).and_then(|rows| rows.map(|row| {
            Some((text(row,"name")?.to_owned(),count(row,"received")?,count(row,"sent")?))
        }).collect::<Option<Vec<_>>>()).filter(|rows|rows.len()<=4096 && rows.iter().map(|v|&v.0).collect::<HashSet<_>>().len()==rows.len());
        if let Some(mut rows) = network {
            rows.sort_by(|a,b|a.0.cmp(&b.0));
            if let Some((prior,at,old)) = &self.network {
                if !boot.is_empty() && prior==boot && time>*at && (time-at).is_finite() && rows.len()==old.len()
                    && rows.iter().zip(old).all(|(a,b)|a.0==b.0 && a.1>=b.1 && a.2>=b.2) {
                    let received=rows.iter().zip(old).map(|(a,b)|(a.1-b.1) as f64/(time-at)).sum::<f64>();
                    let sent=rows.iter().zip(old).map(|(a,b)|(a.2-b.2) as f64/(time-at)).sum::<f64>();
                    if received.is_finite() && sent.is_finite(){sample.received=Some(received.min(MOST as f64));sample.sent=Some(sent.min(MOST as f64));}
                }
            }
            self.network=Some((boot.into(),time,rows));
        } else { self.network=None; }
        let rows = value.get("cpu").and_then(View::array).map(|rows| rows.map(|row| {
            let ticks = row.get("ticks").and_then(View::array).map(|values| {
                let values = values.map(|v| v.unsigned().and_then(|v| u32::try_from(v).ok()).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
                values.try_into().map_err(|_| invalid())
            }).transpose()?;
            Ok(Cpu { name: text(row, "name").ok_or_else(invalid)?.into(), busy: count(row, "busy").ok_or_else(invalid)?, total: count(row, "total").ok_or_else(invalid)?, ticks })
        }).collect::<io::Result<Vec<_>>>()).transpose()?;
        if let Some(rows) = rows {
            let rows: Vec<_> = if local { rows.into_iter().filter(|r| r.name != "cpu").collect() } else { rows };
            if local {
                let old = self.cpu.as_ref().map(|(_, _, rows)| rows);
                let mut valid = old.is_some_and(|old| old.len() == rows.len()) && !rows.is_empty();
                for (index, row) in rows.iter().enumerate() {
                    let ticks = row.ticks.ok_or_else(invalid)?;
                    let before = old.and_then(|old| old.get(index)).and_then(|r| r.ticks).unwrap_or(ticks);
                    valid &= ticks.iter().zip(before).all(|(now, old)| *now >= old);
                    let delta: [u64; 4] = std::array::from_fn(|i| u64::from(ticks[i].wrapping_sub(before[i])));
                    let total: u64 = delta.iter().sum();
                    sample.cores.push(if total > 0 { (total - delta[2]) as f64 / total as f64 * 100.0 } else { 0.0 });
                }
                if valid { sample.cpu = Some(sample.cores.iter().sum::<f64>() / sample.cores.len() as f64) }
            } else if let Some((prior, at, old)) = &self.cpu {
                if !boot.is_empty() && prior == boot && time > *at && (time-at).is_finite() && rows.len() <= 8193
                    && rows.len() == old.len() && rows.first().is_some_and(|r| r.name == "cpu")
                    && rows.iter().map(|r| &r.name).collect::<HashSet<_>>().len() == rows.len()
                    && rows.iter().zip(old).all(|(r,o)| r.name == o.name && r.total > o.total && r.busy >= o.busy
                        && r.busy <= r.total && o.busy <= o.total && r.busy-o.busy <= r.total-o.total) {
                    let mut values = rows.iter().zip(old).map(|(r,o)| (r.busy-o.busy) as f64 / (r.total-o.total) as f64 * 100.0);
                    sample.cpu = values.next(); sample.cores = values.collect();
                }
            }
            self.cpu = Some((boot.into(), time, rows));
        } else if !local { self.cpu = None }
        Ok(sample)
    }
    fn processes(&mut self, value: View<'_>) -> io::Result<StatsProcesses> {
        let result = (|| {
            let boot = text(value, "boot").filter(|s| safe(s, 256)).ok_or_else(invalid)?;
            let time = number(value, "monotonic").filter(|n| *n >= 0.0).ok_or_else(invalid)?;
            let truncated = value.get("truncated").and_then(View::boolean).ok_or_else(invalid)?;
            let rows = value.get("processes").and_then(View::array).ok_or_else(invalid)?;
            let before = self.processes.as_ref().filter(|(prior, at, _)| prior == boot && time > *at && (time-at).is_finite());
            let (mut current, mut pids, mut output) = (HashMap::new(), HashSet::new(), Vec::new());
            for row in rows {
                let pid = count(row, "pid").filter(|p| *p > 0 && *p <= i32::MAX as u64).ok_or_else(invalid)? as u32;
                if !pids.insert(pid) || pids.len() > 4096 { return Err(invalid()) }
                let start = row.get("start").map(|v| v.string().filter(|s| safe(s,64)).ok_or_else(invalid)).transpose()?;
                if let Some(start) = start {
                    let parts: Vec<_> = start.split(':').collect();
                    if !(1..=2).contains(&parts.len()) || parts.iter().any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.parse::<u64>().is_err())
                        || (parts.len()==2 && parts[1].parse::<u64>().map_err(|_|invalid())? >= 1_000_000) { return Err(invalid()) }
                }
                let name = text(row,"name").filter(|s|safe(s,128)).ok_or_else(invalid)?;
                let rss = count(row,"rss").filter(|n|*n<=i64::MAX as u64).ok_or_else(invalid)?;
                let cpu = if row.get("cpu").is_some() { Some(number(row,"cpu").filter(|n|*n>=0.0).ok_or_else(invalid)?) } else {
                    let start = start.ok_or_else(invalid)?; let nanos = count(row,"cpuNanos").ok_or_else(invalid)?;
                    current.insert(pid,(start.into(),nanos));
                    before.and_then(|(_,at,rows)| {let (birth,old)=rows.get(&pid)?; (birth==start).then_some(())?;
                        Some(nanos.checked_sub(*old)? as f64 / 1_000_000_000.0 / (time-at) * 100.0) }).filter(|n|n.is_finite()&&*n>=0.0)
                };
                output.push(StatsProcess {pid,name:name.into(),cpu,rss:Some(rss)});
            }
            Ok((StatsProcesses { rows:output,truncated },(boot.into(),time,current)))
        })();
        match result {Ok((output,counters))=>{self.processes=Some(counters);Ok(output)},Err(error)=>{self.processes=None;Err(error)}}
    }
}
