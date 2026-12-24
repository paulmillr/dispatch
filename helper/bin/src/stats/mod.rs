//! Host statistics read in owned, deadline-bounded instances of this helper.
mod source;
mod rates;
pub mod recorder;
use crate::{tape::Tape, value};
use messages::api::{SystemValue, notify};
use std::{ffi::OsString, io::{self, Read, Write}, os::{fd::{AsRawFd, RawFd}, unix::process::CommandExt}, process::{Child, ChildStdout, Command, ExitStatus, Stdio}};

/// A private physical worker; its stdout is the generated SystemValue layout, never the old helper wire.
pub fn worker(args: &[OsString]) -> io::Result<()> {
    let [slot, local] = args else { return Err(io::ErrorKind::InvalidInput.into()) };
    let slot = slot.to_str().and_then(|s| s.parse::<usize>().ok()).filter(|n| *n < 3).ok_or(io::ErrorKind::InvalidInput)?;
    let local = match local.to_str() { Some("0") => false, Some("1") => true, _ => return Err(io::ErrorKind::InvalidInput.into()) };
    #[cfg(target_os = "macos")]
    if slot == 1 { source::macos::background(); }
    let frame = match source::read(["stats.host", "stats.processes", "stats.disks"][slot], local) {
        Ok(bytes) => value::map(vec![("value", value::bytes(&bytes))]),
        Err(error) => value::map(vec![("error", value::bytes(&value::error(&error)))]),
    };
    io::stdout().lock().write_all(&frame.encoded())
}

struct Job {
    child: Option<Child>,
    descriptor: Option<crate::io::Descriptor>,
    output: Option<ChildStdout>,
    bytes: Vec<u8>,
    eof: bool,
    deadline: u64,
    status: Option<ExitStatus>,
    failure: Option<io::Error>,
    limit: usize,
    group: bool,
}
impl Job {
    fn start(slot: usize, local: bool, deadline: u64) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("stats-worker").arg(slot.to_string()).arg(if local { "1" } else { "0" }).process_group(0);
        Self::command(command, deadline, 2 * 1024 * 1024, true)
    }
    fn command(mut command: Command, deadline: u64, limit: usize, group: bool) -> io::Result<Self> {
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let output = child.stdout.take().expect("piped worker stdout");
        let mut job = Self { child: Some(child), descriptor:None, output: Some(output), bytes: Vec::new(), eof: false, deadline, status: None, failure: None, limit, group };
        if let Err(error) = crate::io::nonblocking(job.output.as_ref().unwrap().as_raw_fd()) { job.stop()?; return Err(error) }
        Ok(job)
    }
    fn waiting(deadline: u64, failure: Option<io::Error>) -> Self {
        Self { child: None, descriptor:None, output: None, bytes: Vec::new(), eof: false, deadline, status: None, failure, limit: 0, group: false }
    }
    fn release(&mut self,tape:&Tape,slot:usize)->io::Result<()> {
        if let Some(descriptor)=self.descriptor.take(){
            tape.call(&format!("stats/job/{slot}"),"close",value::signed(descriptor.id().into()).encoded(),||{self.stop()?;Ok(Vec::new())})?;
        }
        Ok(())
    }
    fn cancel(&mut self) -> io::Result<()> {
        if let Some(child) = &self.child {
            unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
            let pid = child.id() as i32;
            if unsafe { kill(if self.group { -pid } else { pid }, 9) } != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(3) { return Err(error) }
            }
        }
        Ok(())
    }
    /// True once its worker ended; a wait that fails is its end too (it is never waited for or killed again).
    fn closed(&mut self) -> io::Result<bool> {
        match self.child.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => return Ok(false),
            Some(Ok(Some(status))) => self.status = Some(status),
            Some(Err(error)) => { (self.child, self.output) = (None, None); return Err(error) }
            None => {}
        }
        (self.child, self.output) = (None, None);
        Ok(true)
    }
    fn stop(&mut self) -> io::Result<()> {
        let killed = self.cancel();
        self.output = None;
        let Some(mut child) = self.child.take() else { return killed };
        // A kill that fails because nothing is left to kill (a Mac's group of only zombies: EPERM) stops nothing: it ended.
        match killed { Ok(()) => child.wait().map(drop), Err(error) => if child.try_wait()?.is_some() { Ok(()) } else { Err(error) } }
    }
    fn poll(&mut self, now: u64) -> Option<io::Result<Vec<u8>>> {
        if let Some(error) = self.failure.take() { return Some(Err(error)) }
        let result = (|| {
            if now >= self.deadline { self.stop()?; return Err(io::ErrorKind::TimedOut.into()) }
            let mut block = [0; 16_384];
            if let Some(output) = &mut self.output {
                loop {
                    match output.read(&mut block) {
                        Ok(0) => { self.eof = true; break }
                        Ok(count) => {
                            self.bytes.extend_from_slice(&block[..count]);
                            if self.bytes.len() > self.limit { self.stop()?; return Err(io::ErrorKind::InvalidData.into()) }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => return Err(error),
                    }
                }
            }
            if self.status.is_none() {
                let Some(status) = self.child.as_mut().expect("a live worker").try_wait()? else { return Ok(None) };
                self.status = Some(status); self.child = None;
            }
            let status = self.status.expect("an exited worker");
            if !status.success() { return Err(io::Error::other(format!("statistics worker: {status}"))) }
            Ok(self.eof.then(|| std::mem::take(&mut self.bytes)))
        })();
        match result { Ok(None) => None, Ok(Some(bytes)) => Some(Ok(bytes)), Err(error) => Some(Err(error)) }
    }
}
impl Drop for Job { fn drop(&mut self) { let _ = self.stop(); } }

pub(crate) struct Sampler {
    local: bool,
    tape: Tape,
    rates: rates::Rates,
    jobs: [Option<Job>; 3],
    closing: bool,
}
impl Sampler {
    pub fn new(remote: bool, tape: Tape) -> io::Result<Self> {
        let os: String = tape.value("stats", "os", Vec::new(), || Ok(std::env::consts::OS.into()))?;
        Ok(Self { local: !remote && os == "macos", tape, rates: rates::Rates::default(), jobs: [None, None, None], closing: false })
    }
    pub fn start(&mut self, now: u64) -> io::Result<()> {
        for slot in 0..self.jobs.len() {
            let deadline = now.saturating_add(if slot == 2 { 5000 } else { 1000 });
            let mut job = None;
            let descriptor=self.tape.descriptor(&format!("stats/job/{slot}"),"open",vec![slot as u8,u8::from(self.local)],||{
                let opened=Job::start(slot,self.local,deadline)?;
                let fd=opened.output.as_ref().ok_or(io::ErrorKind::BrokenPipe)?.as_raw_fd();job=Some(opened);Ok(fd)
            });
            let (descriptor,failure)=match descriptor{Ok(descriptor)=>(Some(descriptor),None),Err(error)if error.kind()==io::ErrorKind::Unsupported&&self.tape.replaying()=>return Err(error),Err(error)=>(None,Some(error))};
            self.tape.call("stats", "start", vec![slot as u8, u8::from(self.local)], || Ok(Vec::new()))?;
            let mut job=job.unwrap_or_else(||Job::waiting(deadline,failure));job.descriptor=descriptor;
            self.jobs[slot] = Some(job);
        }
        Ok(())
    }
    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> {
        self.jobs.iter().flatten().filter_map(|job|job.descriptor.clone().map(|descriptor|(descriptor,false))).collect()
    }
    pub fn deadline(&self) -> Option<u64> { self.jobs.iter().flatten().map(|job| job.deadline).min() }
    pub fn pending(&self) -> bool { self.jobs.iter().any(Option::is_some) }
    pub fn take(&mut self, now: u64) -> io::Result<Vec<notify::Stats>> {
        let mut values = Vec::new();
        loop {
            let jobs = &mut self.jobs;
            let Some((args, result)) = self.tape.ready("stats", "done", || {
                jobs.iter_mut().enumerate().find_map(|(slot, job)| job.as_mut()?.poll(now).map(|result| (vec![slot as u8], result)))
            })? else { break };
            let [slot] = args.as_slice() else { return Err(io::ErrorKind::InvalidData.into()) };
            let slot = usize::from(*slot);
            if slot >= self.jobs.len() || self.jobs[slot].is_none() { return Err(io::ErrorKind::InvalidData.into()) }
            ended(slot, self.jobs[slot].take().expect("completed statistics job").release(&self.tape,slot));
            match result.and_then(|bytes| {
                let frame = value::read(&bytes)?;
                let view = value::view(&frame);
                if let Some(error) = view.get("error").and_then(value::View::bytes) { return Err(value::failure(error)?) }
                value::read(view.get("value").and_then(value::View::bytes).ok_or(io::ErrorKind::InvalidData)?)
            }).and_then(|value: SystemValue| self.rates.read(slot, self.local, &value)) {
                Ok(send) => values.extend(send.into_iter().map(|value| (slot, value))),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
                Err(_) => self.rates.failed(slot, self.local),
            }
        }
        values.sort_by_key(|(slot, _)| *slot);
        Ok(values.into_iter().map(|(_, value)| value).collect())
    }
    pub fn close(&mut self) -> io::Result<bool> {
        if !self.closing {
            for (slot, job) in self.jobs.iter_mut().enumerate() {
                if let Some(job) = job {
                    // One it cannot kill is still waited for: its own end comes.
                    ended(slot, self.tape.call("stats", "cancel", vec![slot as u8], || { job.cancel()?; Ok(Vec::new()) }).map(drop));
                }
            }
            self.closing = true;
        }
        loop {
            let jobs = &mut self.jobs;
            let Some((args, result)) = self.tape.ready("stats", "stopped", || {
                jobs.iter_mut().enumerate().find_map(|(slot, job)| {
                    match job.as_mut()?.closed() {
                        Ok(false) => None,
                        result => Some((vec![slot as u8], result.map(|_| Vec::new()))),
                    }
                })
            })? else { break };
            let [slot] = args.as_slice() else { return Err(io::ErrorKind::InvalidData.into()) };
            let slot=usize::from(*slot);
            let mut job = self.jobs.get_mut(slot).ok_or(io::ErrorKind::InvalidData)?.take().ok_or(io::ErrorKind::InvalidData)?;
            ended(slot, result.and_then(|_| job.release(&self.tape,slot)));
        }
        Ok(!self.pending())
    }
    pub fn stop(&mut self) {
        for (slot, job) in self.jobs.iter_mut().enumerate() {
            if let Some(mut job) = job.take() {
                ended(slot, self.tape.call("stats", "cancel", vec![slot as u8], || { job.stop()?; Ok(Vec::new()) }).and_then(|_| job.release(&self.tape,slot)));
            }
        }
    }
    #[cfg(test)]
    pub fn children(&self) -> Vec<i32> { self.jobs.iter().flatten().filter_map(|job| Some(job.child.as_ref()?.id() as i32)).collect() }
}

/// A job's own failure (its worker could not be stopped, waited for or released) is its end alone: reported, never the
/// sampler's or the helper's (the part reads again when due).
fn ended(slot: usize, result: io::Result<()>) {
    if let Err(error) = result { note!("dispatch-helper: statistics job {slot} ended: {error}"); }
}

/// A physical read that stays pending, for the parts/carrier integration test. No fabricated sample or reply.
#[cfg(test)]
pub(crate) fn blocked(command: Command, deadline: u64) -> Sampler {
    let mut sampler = Sampler::new(false, Tape::default()).unwrap();
    sampler.jobs[2] = Some(Job::command(command, deadline, 2 * 1024 * 1024, false).unwrap());
    sampler
}

/// The sampler worker's bounded ps command; it stays inside the worker's owned process group.
fn command(command: Command, deadline: std::time::Instant) -> io::Result<Vec<u8>> {
    let started = std::time::Instant::now();
    let until = deadline.saturating_duration_since(started).as_millis().try_into().unwrap_or(u64::MAX);
    let mut job = Job::command(command, until, usize::MAX, false)?;
    loop {
        let now = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        if let Some(result) = job.poll(now) { return result }
        let fds = job.output.as_ref().map(|out| vec![(out.as_raw_fd(), false)]).unwrap_or_default();
        crate::io::wait(&fds, Some(until.saturating_sub(now).min(10)));
    }
}


/// The old phone's stuck-request deadline belongs to the worker owner: a genuinely blocked child is
/// cancelled and reaped, then the same sampler can deliver a later physical read.
#[test]
fn a_stuck_read_is_reaped_and_the_next_read_succeeds() {
    if isolation::isolated() { return; }
    use std::time::{Duration, Instant};
    let mut sleeper = Command::new("/bin/sleep");
    sleeper.arg("30");
    let mut sampler = blocked(sleeper, 20);
    let pid = sampler.children()[0];
    assert!(sampler.take(0).unwrap().is_empty());
    assert!(sampler.pending());
    assert!(sampler.take(20).unwrap().is_empty(), "the timed-out read fabricates no stats");
    assert!(!sampler.pending());
    unsafe extern "C" { fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32; }
    assert_eq!(unsafe { waitpid(pid, &mut 0, 1) }, -1, "the worker has already been reaped");
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(10), "ECHILD");

    // The next child sends a physical disk read through its actual stdout, without temporary files.
    let read = source::read("stats.disks", false).unwrap();
    let frame = value::map(vec![("value", value::bytes(&read))]).encoded();
    // Every byte as an escape of printf's format (`%b` stops at a NUL byte on BSD printf, a Mac's), `%` as `%%`.
    let bytes = frame.iter().map(|&byte| if byte == b'%' { "%%".to_owned() } else { format!("\\{byte:03o}") }).collect::<String>();
    let mut next = Command::new("/usr/bin/printf");
    next.arg(bytes);
    sampler.jobs[2] = Some(Job::command(next, 1_000, 2 * 1024 * 1024, false).unwrap());
    let start = Instant::now();
    let got = loop {
        let now = 21 + u64::try_from(start.elapsed().as_millis()).unwrap();
        let got = sampler.take(now).unwrap();
        if !got.is_empty() { break got; }
        assert!(start.elapsed() < Duration::from_secs(1), "the following read completes");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(matches!(got.as_slice(), [notify::Stats::Disk(disk)] if disk.total > 0));
    assert!(!sampler.pending());
}
