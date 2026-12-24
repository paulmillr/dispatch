//! The `udp` part (9): this helper's UDP servers (spec "helper interfaces": udp.open "returns encryption key, forks and
//! starts local as udp server"): udp.open forks one (host.rs `udp`; the sync host in the meantime, README "Use"), and
//! udp.close ends one no viewer reached. The link's end leaves them serving: they outlive the ssh that asked. The
//! worker lifecycle and raw exchange I/O are kept on the reactor tape; replay runs the same policy without host handles.
use crate::parts::Part;
use crate::surface::Out;
use messages::api::{Call, Outcome, UdpCloseParams, commands};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::work::Worker;

enum Job { Open(messages::api::UdpOpenParams), Close(messages::api::UdpCloseParams) }
enum Done { Open(messages::api::UdpServer), Close }

/// The servers udp.open started on this link, by port.
#[derive(Default)]
pub struct Udp {
    servers: BTreeMap<u16, (Option<String>, messages::api::UdpServer)>,
    queue: VecDeque<(Option<u64>, Job)>,
    active: Option<(u64, Option<u64>, Option<String>)>,
    worker: Option<Worker<std::io::Result<Done>>>,
    serial: u64,
    tape: crate::tape::Tape,
    startup:Option<std::rc::Rc<crate::native::startup::Startup>>,
    closing:bool,
    /// The grant in force when each udp.open in flight was admitted (an SSH client's; the app's own has none).
    admitted: BTreeMap<u64, BTreeSet<String>>,
    /// The epochs those calls were issued, by server port and epoch, with that grant: when one of them takes this
    /// connection's link over (an authorized restart), it is this connection's own and keeps it (`issued`).
    issued: BTreeMap<(u16, u64), BTreeSet<String>>,
}

impl Udp {
    pub fn new(tape:crate::tape::Tape,startup:std::rc::Rc<crate::native::startup::Startup>)->Self{Self{tape,startup:Some(startup),..Default::default()}}
    fn stop(&mut self){self.closing=true;self.queue.retain(|(owner,_)|owner.is_none());if let Some((_,owner,_))=&mut self.active{*owner=None;}}
    /// A job done (`None`: cancelled): its call answered; a server one of this connection's calls was issued is kept,
    /// and its epoch with the grant that call was admitted under (`issued`).
    fn finish(&mut self,call:Option<u64>,client:Option<String>,result:Option<std::io::Result<Done>>,out:&mut Out){
        let grant=call.and_then(|call|self.admitted.remove(&call));
        let Some(result)=result else{return};
        let outcome=match result{
            Ok(Done::Open(at))if call.is_some()=>{
                if let (Some(epoch),Some(grant))=(at.epoch,grant){self.issued.insert((at.port,epoch),grant);}
                self.servers.insert(at.port,(client,at.clone()));let mut bytes=Vec::new();commands::UdpOpen::write_result(&at,&mut bytes);Outcome::Ok(bytes)
            },
            Ok(Done::Open(at))=>{self.queue.push_front((None,Job::Close(UdpCloseParams{port:at.port,epoch:at.epoch,client,key:Some(at.key)})));Outcome::Ok(Vec::new())},
            Ok(Done::Close)=>Outcome::Ok(Vec::new()),Err(error)=>Outcome::Error(error.to_string()),
        };
        if let Some(call)=call{out.result(0,call,outcome);}
    }
}

impl Part for Udp {
    fn ready(&self,command:u16,_params:&[u8])->bool{command!=commands::UdpOpen::ID||!self.startup.as_ref().is_some_and(|startup|startup.searching())}
    fn id(&self) -> u16 {
        commands::UdpOpen::PART
    }

    fn call(&mut self, call: u64, command: u16, params: &[u8], _now: u64, out: &mut Out) {
        if self.closing{out.error(0,call,"UDP discovery is closing");return}
        let outcome = match command {
            commands::UdpOpen::ID => match messages::api::UdpOpenParams::decode(params) {
                Some(params) => {
                    if let Some(grant) = out.permissions.borrow().clone() { self.admitted.insert(call, grant); }
                    self.queue.push_back((Some(call), Job::Open(params)));
                    return;
                },
                None => Outcome::Error("udp.open params do not read".into()),
            },
            commands::UdpClose::ID => {
                let params = UdpCloseParams::decode(params);
                #[cfg(feature = "capture")]
                let params = params.and_then(|params| {
                    if params.client.is_none() { return Some(params) }
                    // The wire capture masks the key; the protected tape keeps the original validation input,
                    // as udp/jobs keeps the offered key. Wrong keys must remain wrong in replay too.
                    let mut public = params.clone();
                    public.key = public.key.map(|_|Vec::new());
                    self.tape.call("udp/close","params",public.encoded(),||Ok(params.encoded())).ok()
                        .and_then(|bytes|UdpCloseParams::decode(&bytes))
                });
                match params.map(|p| (p.clone(), self.servers.get(&p.port))) {
                Some((mut params, Some((client, server)))) if client.is_none() && params.client.is_none()
                    || &params.client == client && params.key.as_ref() == Some(&server.key) && params.epoch == server.epoch => {
                    params.epoch = params.epoch.or(server.epoch);
                    if params.epoch == server.epoch { self.servers.remove(&params.port); }
                    self.queue.push_back((Some(call),Job::Close(params)));
                    return;
                }
                Some((_, Some(_))) => Outcome::Error("UDP discovery offer does not belong to this client".into()),
                Some((params, None)) => Outcome::Error(format!("no UDP server on port {} here",params.port)),
                None => Outcome::Error("udp.close params do not read".into()),
                }
            },
            _ => Outcome::Unsupported,
        };
        out.result(0, call, outcome);
    }

    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{ self.worker.as_ref().and_then(Worker::descriptor).into_iter().map(|(fd,write)|(fd,true,write)).collect() }
    fn deadline(&self,now:u64)->Option<u64>{(self.active.is_none()&&!self.queue.is_empty()).then_some(now)}
    fn step(&mut self,_now:u64,_ready:&[(bool,bool)],out:&mut Out)->std::io::Result<()>{
        if let Some(worker)=&mut self.worker{
            let mut done=Vec::new();worker.drain_with(|completion,_cancelled|done.push(completion))?;
            for completion in done{
                let (id,call,client)=self.active.take().ok_or(std::io::ErrorKind::InvalidData)?;
                if id!=completion.id{return Err(std::io::ErrorKind::InvalidData.into())}
                self.finish(call,client,completion.value,out);
            }
        }
        if self.active.is_none()&&let Some((call,job))=self.queue.pop_front(){
            self.serial=self.serial.checked_add(1).expect("UDP discovery jobs exhausted");let id=self.serial;
            let client=match &job{Job::Open(params)=>params.client.clone(),Job::Close(params)=>params.client.clone()};
            let inputs=crate::host::Inputs::new(self.startup.as_ref().ok_or(std::io::ErrorKind::NotConnected)?)?;
            // A worker that cannot start now fails this job's call, said; the next job tries again (a replay's error is
            // its recording's).
            if self.worker.is_none(){match Worker::new(1,1,self.tape.clone(),"udp/jobs".into()){
                Ok(worker)=>self.worker=Some(worker),
                Err(error) if !self.tape.replaying()=>{if let Some(call)=call{out.error(0,call,format!("UDP discovery did not start: {error}"));}return Ok(())}
                Err(error)=>return Err(error),
            }}
            let tape=self.tape.clone();let section=format!("udp/exchange/{id}");
            self.worker.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.submit(id,move||match job{
                Job::Open(params)=>crate::host::udp(params,tape,section,inputs).map(Done::Open),
                Job::Close(params)=>crate::host::close(params,tape,section,inputs).map(|()|Done::Close),
            })?;
            self.active=Some((id,call,client));
        }
        Ok(())
    }

    fn cancel(&mut self,call: u64,_now: u64,out: &mut Out) -> bool {
        let taken = if let Some((_,owner,_)) = self.active.as_mut().filter(|(_,owner,_)| *owner == Some(call)) { *owner = None; true }
            else if let Some(index) = self.queue.iter().position(|(owner,_)| *owner == Some(call)) { self.queue.remove(index); true } else { false };
        if taken { self.admitted.remove(&call); out.error(0,call,"UDP discovery cancelled"); }
        taken
    }

    fn close(&mut self,_reason:super::Close,now:u64,out:&mut Out)->std::io::Result<bool>{
        self.stop();self.step(now,&[],out)?;
        if self.active.is_some()||!self.queue.is_empty(){return Ok(false)}
        if let Some(worker)=&mut self.worker{worker.close()?;if !worker.finish()?{return Ok(false)}}self.worker=None;Ok(true)
    }
    fn end(&mut self,_now:u64){self.stop();}
    fn issued(&mut self,at:(u16,u64))->Option<BTreeSet<String>>{self.issued.remove(&at)}
}

#[cfg(test)]
#[path = "udp.test.rs"]
mod tests;
