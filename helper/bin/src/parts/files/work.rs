//! Bounded blocking work with event-driven completion and revocable results.
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, RawFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    Full,
    Duplicate,
    Closed,
}

pub struct Completion<T> {
    pub id: u64,
    pub value: Option<T>,
}

struct Job<T> {
    id: u64,
    cancelled: Arc<AtomicBool>,
    run: Box<dyn FnOnce() -> T + Send>,
}

pub struct Executor<T> {
    jobs: Option<mpsc::SyncSender<Job<T>>>,
    workers: Vec<thread::JoinHandle<()>>,
    results: mpsc::Receiver<Completion<T>>,
    wake: UnixStream,
    pending: BTreeMap<u64, Arc<AtomicBool>>,
    capacity: usize,
    failure: Arc<Mutex<Option<io::Error>>>,
}

impl<T: Send + 'static> Executor<T> {
    pub fn new(workers: usize, capacity: usize) -> io::Result<Self> {
        if workers == 0 || capacity == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let (wake, notify) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        notify.set_nonblocking(true)?;
        let (jobs, receive) = mpsc::sync_channel::<Job<T>>(capacity);
        let receive = Arc::new(Mutex::new(receive));
        let (send, results) = mpsc::sync_channel(capacity);
        let failure = Arc::new(Mutex::new(None));
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            let receive = receive.clone();
            let send = send.clone();
            let mut notify = notify.try_clone()?;
            let failure = failure.clone();
            handles.push(thread::Builder::new()
                .name(format!("dispatch-disk-{index}"))
                .spawn(move || {
                    loop {
                        // The lock covers admission only; jobs execute independently.
                        let job = match receive.lock().unwrap().recv() {
                            Ok(job) => job,
                            Err(_) => return,
                        };
                        let value = (!job.cancelled.load(Ordering::Acquire)).then(job.run);
                        if send.send(Completion { id: job.id, value }).is_err() {
                            return;
                        }
                        loop {
                            match notify.write(&[1]) {
                                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                                    continue;
                                }
                                // A full socket already has a readable wakeup; notifications coalesce.
                                Ok(_) => break,
                                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                                Err(error) => {
                                    *failure.lock().unwrap() = Some(error);
                                    // Wake the reader with EOF even when send is forbidden.
                                    let _ = interop::sys::eof(notify.as_fd());
                                    return;
                                }
                            }
                        }
                    }
                })?);
        }
        Ok(Self {
            jobs: Some(jobs),
            workers: handles,
            results,
            wake,
            pending: BTreeMap::new(),
            capacity,
            failure,
        })
    }

    pub fn submit(
        &mut self,
        id: u64,
        run: impl FnOnce() -> T + Send + 'static,
    ) -> Result<(), Rejected> {
        self.submit_cancellable(id, |_| run())
    }

    /// The job checks its token at safe boundaries; cancellation never interrupts a syscall.
    pub fn submit_cancellable(
        &mut self,
        id: u64,
        run: impl FnOnce(Arc<AtomicBool>) -> T + Send + 'static,
    ) -> Result<(), Rejected> {
        let jobs = self.jobs.as_ref().ok_or(Rejected::Closed)?;
        if self.failed(){return Err(Rejected::Closed)}
        if self.pending.contains_key(&id) {
            return Err(Rejected::Duplicate);
        }
        if self.pending.len() >= self.capacity {
            return Err(Rejected::Full);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let token = cancelled.clone();
        jobs
            .try_send(Job {
                id,
                cancelled: cancelled.clone(),
                run: Box::new(move || run(token)),
            })
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => Rejected::Full,
                mpsc::TrySendError::Disconnected(_) => Rejected::Closed,
            })?;
        self.pending.insert(id, cancelled);
        Ok(())
    }

    /// A worker may end normally only after admission was sealed. Its owner must close and reap the whole pool.
    pub fn failed(&self)->bool {
        self.jobs.is_some() && self.workers.iter().any(|worker|worker.is_finished())
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        self.pending.get(&id).is_some_and(|token| {
            token.store(true, Ordering::Release);
            true
        })
    }

    /// Seal admission and request cancellation of client-owned work.
    pub fn close(&mut self) {
        self.jobs.take();
        for token in self.pending.values() {
            token.store(true, Ordering::Release);
        }
    }

    /// Call after draining completions. Worker EOF keeps the wake fd readable until
    /// every thread (including its destructors) has exited; joining cannot block here.
    pub fn finish(&mut self) -> io::Result<bool> {
        if self.jobs.is_some() || self.workers.iter().any(|worker| !worker.is_finished()) {
            return Ok(false);
        }
        let mut failed = false;
        for worker in self.workers.drain(..) {
            failed |= worker.join().is_err();
        }
        if failed {
            self.pending.clear();
            return Err(io::Error::other("blocking worker panicked"));
        }
        Ok(self.pending.is_empty())
    }

    pub fn drain(&mut self, mut emit: impl FnMut(Completion<T>)) -> io::Result<()> {
        self.drain_with(|mut completion, cancelled| {
            if cancelled { completion.value = None; }
            emit(completion);
        })
    }

    /// Native effect owners must observe a completed effect even after cancellation,
    /// so they can record/drain its actual outcome before acknowledging cancellation.
    pub fn drain_with(&mut self, mut emit: impl FnMut(Completion<T>, bool)) -> io::Result<()> {
        let mut bytes = [0; 256];
        loop {
            match self.wake.read(&mut bytes) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        while let Ok(completion) = self.results.try_recv() {
            let cancelled = self.pending.remove(&completion.id).unwrap();
            emit(completion, cancelled.load(Ordering::Acquire));
        }
        Ok(())
    }
}

impl<T> AsRawFd for Executor<T> {
    fn as_raw_fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
}

impl<T> Drop for Executor<T> {
    fn drop(&mut self) {
        // Callers requiring physical completion close/drain/finish before dropping.
        // Drop remains nonblocking for existing users and requests cancellation.
        for token in self.pending.values() {
            token.store(true, Ordering::Release);
        }
    }
}

/// An accepted disk job is completed on its recorded pass; only the live owner has threads.
pub struct Worker<T> {
    tape:crate::tape::Tape,section:String,live:Option<Executor<T>>,descriptor:Option<crate::io::Descriptor>,
    pending:std::collections::BTreeSet<u64>,jobs:BTreeMap<u64,Box<dyn FnOnce()->T+Send>>,closing:bool,joined:bool,capacity:usize,
}
impl<T:Send+'static> Worker<T> {
    pub fn new(workers:usize,capacity:usize,tape:crate::tape::Tape,section:String)->io::Result<Self>{
        let mut live=None;
        let args=crate::value::list(vec![crate::value::unsigned(workers as u64),crate::value::unsigned(capacity as u64)]).encoded();
        let descriptor=tape.descriptor(&section,"open",args,||{let worker=Executor::new(workers,capacity)?;let fd=worker.as_raw_fd();live=Some(worker);Ok(fd)})?;
        Ok(Self{tape,section,live,descriptor:Some(descriptor),pending:Default::default(),jobs:Default::default(),closing:false,joined:false,capacity})
    }
    /// Whether a job submitted now is admitted as far as its count goes (`capacity` jobs at most are out): a caller with
    /// more to do waits for a later pass instead of taking a refusal (a refusal out of a part's `step` ended the
    /// helper).
    pub fn room(&self)->bool{self.pending.len()<self.capacity}
    pub fn descriptor(&self)->Option<(crate::io::Descriptor,bool)>{self.descriptor.clone().map(|fd|(fd,false))}
    pub fn submit(&mut self,id:u64,run:impl FnOnce()->T+Send+'static)->io::Result<()>{self.submit_cancellable(id,|_|run())}
    pub fn submit_cancellable(&mut self,id:u64,run:impl FnOnce(Arc<AtomicBool>)->T+Send+'static)->io::Result<()>{
        if self.closing{return Err(io::ErrorKind::BrokenPipe.into())}if self.pending.contains(&id){return Err(io::ErrorKind::AlreadyExists.into())}
        let mut run=Some(run);let live=&mut self.live;
        self.tape.fact(&self.section,"submit",crate::value::unsigned(id).encoded(),||{live.as_mut().ok_or(io::ErrorKind::NotConnected)?.submit_cancellable(id,run.take().unwrap()).map_err(|error|io::Error::other(format!("worker admission: {error:?}")))?;Ok(Vec::new())},unit)?;
        if let Some(run)=run{self.jobs.insert(id,Box::new(move||run(Arc::new(AtomicBool::new(false)))));}self.pending.insert(id);Ok(())
    }
    pub fn cancel(&mut self,id:u64)->io::Result<bool>{
        self.tape.fact(&self.section,"cancel",crate::value::unsigned(id).encoded(),||Ok(crate::value::boolean(self.live.as_mut().ok_or(io::ErrorKind::NotConnected)?.cancel(id)).encoded()),|bytes|{let value=crate::value::read(bytes)?;crate::value::view(&value).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())})
    }
    pub fn failed(&self)->io::Result<bool>{if self.joined{return Ok(false)}self.tape.fact(&self.section,"failed",Vec::new(),||Ok(crate::value::boolean(self.live.as_ref().ok_or(io::ErrorKind::NotConnected)?.failed()).encoded()),|bytes|{let value=crate::value::read(bytes)?;crate::value::view(&value).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())})}
    pub fn close(&mut self)->io::Result<()>{
        if !self.closing{self.tape.fact(&self.section,"seal",Vec::new(),||{self.live.as_mut().ok_or(io::ErrorKind::NotConnected)?.close();Ok(Vec::new())},unit)?;self.closing=true;}Ok(())
    }
    pub fn drain(&mut self,mut emit:impl FnMut(Completion<T>))->io::Result<()>{self.drain_with(|mut done,cancelled|{if cancelled{done.value=None}emit(done)})}
    pub fn drain_with(&mut self,mut emit:impl FnMut(Completion<T>,bool))->io::Result<()>{
        let mut events=Vec::new();let live=&mut self.live;
        let Some((args,result))=self.tape.ready(&self.section,"complete",||{
            let worker=live.as_mut()?;
            if let Err(error)=worker.drain_with(|done,cancelled|events.push((done,cancelled))){return Some((Vec::new(),Err(error)))}
            if events.is_empty(){return None}
            Some((Vec::new(),Ok(crate::value::list(events.iter().map(|(done,cancelled)|crate::value::list(vec![crate::value::unsigned(done.id),crate::value::boolean(done.value.is_some()),crate::value::boolean(*cancelled)])).collect()).encoded())))
        })?else{return Ok(())};
        self.tape.decoded(&self.section,"complete",&args,unit)?;
        let rows=self.tape.decoded(&self.section,"complete",&result?,|bytes|{
            let value=crate::value::read(bytes)?;let list=crate::value::view(&value).array().ok_or(io::ErrorKind::InvalidData)?;
            let mut seen=std::collections::BTreeSet::new();let mut rows=Vec::new();
            for row in list{let parts=row.array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();if parts.len()!=3{return Err(io::ErrorKind::InvalidData.into())}let id=parts[0].unsigned().ok_or(io::ErrorKind::InvalidData)?;if !self.pending.contains(&id)||!seen.insert(id){return Err(io::ErrorKind::InvalidData.into())}rows.push((id,parts[1].boolean().ok_or(io::ErrorKind::InvalidData)?,parts[2].boolean().ok_or(io::ErrorKind::InvalidData)?));}Ok(rows)
        })?;
        if self.tape.replaying(){for(id,present,cancelled)in rows{let run=self.jobs.remove(&id).ok_or(io::ErrorKind::InvalidData)?;self.pending.remove(&id);emit(Completion{id,value:present.then(run)},cancelled)}}else{for(done,cancelled)in events{self.pending.remove(&done.id);emit(done,cancelled)}}
        Ok(())
    }
    pub fn finish(&mut self)->io::Result<bool>{
        if self.joined{return Ok(true)}
        let live=&mut self.live;
        if let Some((args,result))=self.tape.ready(&self.section,"joined",||match live.as_mut()?.finish(){Ok(false)=>None,Ok(true)=>Some((Vec::new(),Ok(Vec::new()))),Err(error)=>Some((Vec::new(),Err(error)))})?{
            self.tape.decoded(&self.section,"joined",&args,unit)?;
            let result=match result{Ok(bytes)=>{self.tape.decoded(&self.section,"joined",&bytes,|bytes|{unit(bytes)?;if !self.pending.is_empty(){return Err(io::ErrorKind::InvalidData.into())}Ok(())})?;Ok(())},Err(error)=>Err(error)};self.joined=true;
            let descriptor=self.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?;
            self.tape.fact(&self.section,"close",crate::value::signed(descriptor.id().into()).encoded(),||{self.live.take();Ok(Vec::new())},unit)?;self.descriptor=None;result?;
        }
        Ok(self.joined)
    }
}
impl<T> Drop for Worker<T>{fn drop(&mut self){if let Some(worker)=&mut self.live{worker.jobs.take();for token in worker.pending.values(){token.store(true,Ordering::Release);}}}}

/// Lazily-started `Worker<io::Result<T>>` with pending-id tracking and deferred close/cancel failure reporting.
pub struct LazyWorker<T> {
    tape: crate::tape::Tape,
    section: String,
    capacity: usize,
    work: Option<Worker<io::Result<T>>>,
    pending: std::collections::BTreeSet<u64>,
    closed: bool,
    joined: bool,
    failure: Option<io::Error>,
}

impl<T: Send + 'static> LazyWorker<T> {
    pub fn new(capacity: usize, tape: crate::tape::Tape, section: String) -> Self {
        Self { tape, section, capacity, work: None, pending: Default::default(), closed: false, joined: false, failure: None }
    }

    pub fn is_closed(&self) -> bool { self.closed }
    pub fn contains(&self, id: u64) -> bool { self.pending.contains(&id) }
    pub fn len(&self) -> usize { self.pending.len() }

    fn worker(&mut self) -> io::Result<&mut Worker<io::Result<T>>> {
        if self.closed { return Err(io::ErrorKind::BrokenPipe.into()) }
        if self.work.is_none() {
            self.work = Some(Worker::new(1, self.capacity, self.tape.clone(), format!("{}/worker", self.section))?);
        }
        Ok(self.work.as_mut().unwrap())
    }

    pub fn submit(&mut self, id: u64, run: impl FnOnce() -> io::Result<T> + Send + 'static) -> io::Result<()> {
        if self.pending.contains(&id) { return Err(io::ErrorKind::AlreadyExists.into()) }
        self.worker()?.submit(id, run)?;
        self.pending.insert(id);
        Ok(())
    }

    pub fn submit_cancellable(&mut self, id: u64, run: impl FnOnce(Arc<AtomicBool>) -> io::Result<T> + Send + 'static) -> io::Result<()> {
        if self.pending.contains(&id) { return Err(io::ErrorKind::AlreadyExists.into()) }
        self.worker()?.submit_cancellable(id, run)?;
        self.pending.insert(id);
        Ok(())
    }

    pub fn step(&mut self) -> io::Result<Vec<(u64, io::Result<T>)>> {
        if let Some(error) = self.failure.take() { return Err(error) }
        if self.joined { return Ok(Vec::new()) }
        let mut results = Vec::new();
        if let Some(work) = &mut self.work {
            work.drain_with(|done, _| results.push((done.id, done.value.unwrap_or_else(|| Err(io::ErrorKind::Interrupted.into())))))?;
        }
        for (id, _) in &results {
            if !self.pending.remove(id) { return Err(io::ErrorKind::InvalidData.into()) }
        }
        Ok(results)
    }

    pub fn descriptors(&self) -> Vec<(crate::io::Descriptor, bool)> {
        self.work.as_ref().and_then(|work| work.descriptor()).into_iter().collect()
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        if !self.pending.contains(&id) { return false }
        if let Some(work) = &mut self.work && let Err(error) = work.cancel(id) { self.failure.get_or_insert(error); }
        true
    }

    pub fn cancel_any(&mut self, id: u64) {
        if let Some(work) = &mut self.work && let Err(error) = work.cancel(id) { self.failure.get_or_insert(error); }
    }

    pub fn close(&mut self) {
        self.closed = true;
        if let Some(work) = &mut self.work && let Err(error) = work.close() { self.failure.get_or_insert(error); }
    }

    pub fn finish(&mut self) -> io::Result<bool> {
        if let Some(error) = self.failure.take() { return Err(error) }
        if self.joined { return Ok(true) }
        if !self.closed { return Ok(false) }
        // A panicked worker has no logical completion; reap it before waiting on that completion.
        let joined = match self.work.as_mut().map_or(Ok(true), |work| work.finish()) {
            Ok(joined) => joined,
            Err(error) => { self.joined = true; return Err(error) }
        };
        if !self.pending.is_empty() { return Ok(false) }
        self.joined = joined;
        Ok(joined)
    }
}

fn unit(bytes:&[u8])->io::Result<()>{if bytes.is_empty(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())}}
