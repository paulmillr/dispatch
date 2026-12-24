//! A pane's private hook endpoint carries the current generated Envelope protocol only.
use messages::api::{self,Call,Envelope,EnvelopeCall,EnvelopeCancel,EnvelopeResult,Outcome,commands};
use std::{collections::{BTreeMap,VecDeque},fs::{File,Metadata},io::{self,Read,Write},os::{unix::{fs::{FileTypeExt,MetadataExt},ffi::{OsStrExt,OsStringExt},net::{UnixListener,UnixStream}}},path::{Path,PathBuf},time::{Duration,Instant}};
// Original native hook service bounds: one MiB per native message, 128 connected senders.
pub const LIMIT:usize=1_048_576;
const PEERS:usize=128;
pub const ENDPOINT:&str="DISPATCH_HELPER_ENDPOINT";
pub const CAPABILITY:&str="DISPATCH_HELPER_CAPABILITY";
/// This terminal's hook endpoint; an empty one (a plain tmux session typed in a helper shell) is none.
pub fn endpoint()->Option<std::ffi::OsString>{std::env::var_os(ENDPOINT).filter(|endpoint|!endpoint.is_empty())}

mod observations;
use observations::Observations;
use crate::value;
use crate::io::Resource;
use crate::value::View;
use std::os::fd::AsRawFd;
pub struct Reservation {listener:Resource<UnixListener>,path:PathBuf,identity:Option<Metadata>,capability:Vec<u8>,token:Vec<u8>}
impl Reservation {
    pub(crate) fn project(&self,key:&std::ffi::OsStr,actual:&std::ffi::OsStr)->io::Result<Option<Vec<u8>>>{
        use std::os::unix::ffi::OsStrExt;
        let expected=if key==ENDPOINT{Some(self.path.as_os_str().as_bytes().to_vec())}else if key==CAPABILITY{Some(self.capability.iter().map(|b|format!("{b:02x}")).collect::<String>().into_bytes())}else{None};
        let Some(expected)=expected else{return Ok(None)};
        if actual.as_bytes()!=expected{return Err(io::Error::new(io::ErrorKind::InvalidData,"native spawn capability does not belong to its reservation"))}
        Ok(Some(self.token.clone()))
    }
    pub fn environment(&self,command:&mut std::process::Command){command.env(ENDPOINT,&self.path).env(CAPABILITY,self.capability.iter().map(|b|format!("{b:02x}")).collect::<String>());}
}
impl Drop for Reservation {fn drop(&mut self){let path=&self.path;let identity=&self.identity;let _=self.listener.close(||{if identity.as_ref().is_some_and(|identity|std::fs::symlink_metadata(path).is_ok_and(|m|m.file_type().is_socket()&&m.dev()==identity.dev()&&m.ino()==identity.ino())){let _=std::fs::remove_file(path);}});}}
struct Pane {reservation:Reservation,owner:api::SshProcess}
struct Pending {socket:Resource<UnixStream>,endpoint:u16,source:api::SshProcess,capability:Vec<u8>,grant:Option<Grant>,deadline:Instant}
struct Peer {endpoint:u16,capability:Vec<u8>,grant:Option<Grant>,socket:Resource<UnixStream>,pane:u16,source:api::SshProcess,owner:api::SshProcess,buffer:Vec<u8>,output:VecDeque<u8>,call:Option<u64>,command:Option<(u16,u16)>,replying:bool,deadline:Instant}
pub struct Incoming {pub part:u16,pub connection:u64,pub pane:u16,pub source:api::SshProcess,pub owner:api::SshProcess,pub capability:Vec<u8>,pub envelope:Envelope}
pub struct Hub {observations:Observations,origin:Instant,current:Instant,accepting:bool,root:std::rc::Rc<crate::native::Startup>,panes:BTreeMap<u16,Pane>,pending:BTreeMap<u64,Pending>,peers:BTreeMap<u64,Peer>,serial:u64,incoming:VecDeque<Incoming>,delivered:Vec<(u16,u64,bool)>,leases:Vec<Lease>,publisher:Option<crate::process::discovery::worker::Worker>,identity:Option<api::SshProcess>,publishing:bool,dirty:bool,shared:std::cell::OnceCell<Reservation>}
impl Hub {
    pub fn new(root:std::rc::Rc<crate::native::Startup>)->Self{let origin=Instant::now();Self{observations:Default::default(),origin,current:origin,accepting:true,root,panes:BTreeMap::new(),pending:BTreeMap::new(),peers:BTreeMap::new(),serial:0,incoming:VecDeque::new(),delivered:Vec::new(),leases:Vec::new(),publisher:None,identity:None,publishing:false,dirty:false,shared:std::cell::OnceCell::new()}}
    pub fn taped(&mut self,tape:crate::tape::Tape){assert!(self.panes.is_empty()&&self.peers.is_empty()&&self.pending.is_empty());self.observations.tape=tape;}
    pub fn resume(&mut self){self.accepting=true;}
    #[cfg(test)]
    pub(crate) fn accepting(&self)->bool{self.accepting}
    pub fn pause(&mut self){self.accepting=false;self.pending.clear();let idle=self.peers.iter().filter_map(|(&id,p)|(p.call.is_none()&&!p.replying).then_some(id)).collect::<Vec<_>>();for id in idle{self.close(id)}}
    pub fn reserve(&self)->io::Result<Reservation>{
        #[cfg(test)]
        if RESERVE_REFUSED.get(){return Err(io::Error::other("no endpoint can be made"))}
        let mut live=None;
        let bytes=self.observations.tape.call("native/hooks","reserve",value::null().encoded(),||{
            let mut capability=vec![0;16];File::open("/dev/urandom")?.read_exact(&mut capability)?;
            let name=capability.iter().map(|b|format!("{b:02x}")).collect::<String>();let path=self.root.get()?.path.join(format!("h{name}"));
            let listener=crate::surface::listen(&path)?;listener.set_nonblocking(true)?;
            let identity=std::fs::symlink_metadata(&path)?;if !identity.file_type().is_socket(){return Err(io::ErrorKind::InvalidData.into())}
            let token=self.observations.token(&capability);
            live=Some((listener,path,identity,capability));Ok(value::bytes(&token).encoded())
        })?;
        let owned=value::read(&bytes)?;let token=value::view(&owned).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec();
        let name=token.iter().map(|b|format!("{b:02x}")).collect::<String>();
        let (physical,path,identity,capability)=if let Some((listener,path,identity,capability))=live{(Some(listener),path,Some(identity),capability)}else{(None,self.root.get()?.path.join(format!("h{name}")),None,token.clone())};
        let listener=Resource::open(self.observations.tape.clone(),format!("native/hooks/listener/{name}/resource"),physical)?;
        Ok(Reservation{listener,path,identity,capability,token})
    }

    /// The one endpoint of every terminal this helper has a multiplexer start (a Herdr server, its panes): upstream's route
    /// (herdr client.rs Herdr::environment DISPATCH_HELPER_ENDPOINT), so a launch there configures its agent's hooks as in
    /// a native terminal. Its shell is not this helper's child: a peer belongs to the pane whose verified shell it descends
    /// from (`step`'s owners), as a borrowed backend's. None when no endpoint can be made (the agent runs without hooks).
    pub fn shared(&self)->Option<Vec<(String,String)>>{
        if self.shared.get().is_none(){match self.reserve(){Ok(reservation)=>{let _=self.shared.set(reservation);},Err(error)=>{note!("dispatch-helper: multiplexer hook endpoint unavailable: {:?}",error.kind());return None}}}
        let shared=self.shared.get()?;
        // An external multiplexer receives the physical authority, not the reservation's public equality token.
        // Keep that raw input before encoding its exact native request; never recover it from a recorded send.
        let capability=self.observations.tape.fact("native/hooks","shared_capability",value::bytes(&shared.token).encoded(),
            ||Ok(value::bytes(&shared.capability).encoded()),|bytes|{
                let owned=value::read(bytes)?;
                value::view(&owned).bytes().filter(|bytes|bytes.len()==16).map(|bytes|bytes.to_vec()).ok_or_else(||io::ErrorKind::InvalidData.into())
            });
        let capability=match capability{Ok(capability)=>capability,Err(error)=>{note!("dispatch-helper: multiplexer hook authority input unavailable: {:?}",error.kind());return None}};
        let name=capability.iter().map(|b|format!("{b:02x}")).collect::<String>();
        Some(vec![(ENDPOINT.into(),shared.path.with_file_name(format!("h{name}")).to_string_lossy().into_owned()),(CAPABILITY.into(),name)])
    }
    pub fn insert(&mut self,pane:u16,owner:api::SshProcess,reservation:Reservation)->io::Result<()>{
        let bytes=self.observations.tape.call("native/hooks","owner",value::unsigned(pane.into()).encoded(),||Ok(owner.encoded()))?;
        let owner=api::SshProcess::decode(&bytes).ok_or(io::ErrorKind::InvalidData)?;
        self.remove(pane);self.panes.insert(pane,Pane{reservation,owner});Ok(())
    }
    pub fn remove(&mut self,pane:u16){self.panes.remove(&pane);self.pending.retain(|_,p|p.endpoint!=pane);let closed=self.peers.iter().filter_map(|(&id,p)|(p.endpoint==pane).then_some(id)).collect::<Vec<_>>();for id in closed{self.close(id)}}
    pub fn origins(&self)->impl Iterator<Item=(u16,&api::SshProcess,&[u8])>{self.panes.iter().map(|(&pane,entry)|(pane,&entry.owner,entry.reservation.token.as_slice()))}
    pub fn retain(&mut self,live:impl Fn(u16,&api::SshProcess,&[u8])->bool){let gone=self.origins().filter_map(|(pane,owner,token)|(!live(pane,owner,token)).then_some(pane)).collect::<Vec<_>>();for pane in gone{self.remove(pane)}}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.panes.values().filter(|_|self.accepting).filter_map(|p|p.reservation.listener.descriptor.clone().map(|descriptor|(descriptor,false))).chain(self.peers.values().filter_map(|p|p.socket.descriptor.clone().map(|descriptor|(descriptor,!p.output.is_empty())))).chain(self.leases.iter().filter(|_|self.accepting).filter_map(|lease|lease.reservation.listener.descriptor.clone().map(|descriptor|(descriptor,false)))).chain(self.shared.get().filter(|_|self.accepting).and_then(|shared|shared.listener.descriptor.clone().map(|descriptor|(descriptor,false)))).chain(self.publisher.iter().flat_map(|worker|worker.descriptors())).collect()}
    pub fn deadline(&self)->Option<Instant>{self.peers.values().map(|p|p.deadline).chain(self.pending.values().map(|p|p.deadline)).min()}
    pub fn take(&mut self,part:u16)->Vec<Incoming>{let (taken,kept):(Vec<_>,Vec<_>)=self.incoming.drain(..).partition(|request|request.part==part);self.incoming=kept.into_iter().collect();taken}
    pub fn delivered(&mut self,part:u16)->Vec<(u64,bool)>{let (taken,kept):(Vec<_>,Vec<_>)=self.delivered.drain(..).partition(|(owner,_,_)|*owner==part);self.delivered=kept;taken.into_iter().map(|(_,id,ok)|(id,ok)).collect()}
    pub fn clear(&mut self){let panes=self.panes.keys().copied().collect::<Vec<_>>();for pane in panes{self.remove(pane)}if !self.leases.is_empty(){self.leases.clear();self.dirty=true;}self.pending.clear();let closed=self.peers.keys().copied().collect::<Vec<_>>();for id in closed{self.close(id)}self.incoming.clear();self.shared.take();}
    pub fn reply(&mut self,connection:u64,outcome:Outcome)->io::Result<()>{
        let peer=self.peers.get_mut(&connection).ok_or(io::ErrorKind::NotFound)?;let call=peer.call.ok_or(io::ErrorKind::InvalidInput)?;
        let mut envelope=Envelope::Result(EnvelopeResult{route:0,call,outcome});
        let mut bytes=Vec::new();envelope.write(&mut bytes);
        // An answer larger than a hook connection carries is that hook's error, told in its place: the hook is answered
        // and nothing else ends.
        if bytes.len()>LIMIT{
            envelope=Envelope::Result(EnvelopeResult{route:0,call,outcome:Outcome::Error("too_large: the answer is larger than a hook connection carries".into())});
            bytes.clear();envelope.write(&mut bytes);
        }
        if self.observations.tape.recording()||self.observations.tape.replaying(){
            #[cfg(feature="capture")]
            {let public=captures::public_envelope(&envelope,peer.command)?;let mut projected=Vec::new();public.write(&mut projected);if projected!=bytes{return Err(io::Error::new(io::ErrorKind::InvalidData,"hook response contains secret fields; raw write lengths cannot be recorded"))}}
            self.observations.tape.call(&format!("native/hooks/peer/{connection}"),"reply",value::bytes(&bytes).encoded(),||Ok(value::null().encoded()))?;
        }
        let mut frame=Vec::new();messages::wire::varint(&mut frame,bytes.len() as u64);frame.extend(bytes);peer.output.extend(frame);peer.call=None;peer.replying=true;peer.deadline=self.current+Duration::from_secs(30);Ok(())
    }
    pub fn step(&mut self,owners:&[(u16,api::SshProcess)])->io::Result<()>{
        if self.panes.is_empty()&&self.leases.is_empty()&&self.shared.get().is_none()&&self.peers.is_empty()&&self.pending.is_empty(){return Ok(())}
        let owners=owners.iter().cloned().chain(self.panes.iter().map(|(&pane,p)|(pane,p.owner.clone()))).collect::<Vec<_>>();
        let obs=&self.observations;
        let clock=obs.tape.call("native/hooks","clock",value::null().encoded(),||Ok(value::unsigned(self.origin.elapsed().as_micros().try_into().map_err(|_|io::ErrorKind::InvalidData)?).encoded()))?;
        let now=self.origin+Duration::from_micros(value::view(&value::read(&clock)?).unsigned().ok_or(io::ErrorKind::InvalidData)?);
        self.current=now;let uid=obs.uid()?;
        for (pane,reservation,grant) in self.panes.iter().filter(|_|self.accepting).map(|(&pane,entry)|(pane,&entry.reservation,None)).chain(self.leases.iter().filter(|_|self.accepting).map(|lease|(lease.grant.binding.terminal,&lease.reservation,Some(&lease.grant))))
            .chain(self.shared.get().filter(|_|self.accepting).map(|shared|(0,shared,None))) {for _ in 0..PEERS.saturating_sub(self.peers.len()+self.pending.len()){
            let section=&reservation.listener.section;let mut accepted=None;
            let event=obs.tape.ready(&section,"accept",||{
                let listener=reservation.listener.physical.as_ref()?;
                match listener.accept(){Ok((socket,_))=>{accepted=Some(socket);Some((value::null().encoded(),Ok(value::null().encoded())))},Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>None,Err(e)=>Some((value::null().encoded(),Err(e)))}
            })?;
            // An accept that fails (descriptors exhausted, the peer gone) leaves that connection for a later pass: the
            // endpoint stays (its end pauses every pane's hooks: native.rs). A replay's error is its recording's.
            let Some((_,event))=event else{break};if let Err(error)=event{if obs.tape.replaying(){return Err(error)}crate::hooks::noted(&ACCEPT,&format!("dispatch-helper: a hook connection was not taken: {error}"));break}
            self.serial=self.serial.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?;
            let section=format!("native/hooks/peer/{}",self.serial);
            let socket=Resource::open(obs.tape.clone(),format!("{section}/resource"),accepted)?;
            let Ok(credentials)=obs.credentials(&section,socket.descriptor.as_ref().expect("open hook peer"))else{continue};
            if credentials.uid!=uid{continue}
            let Ok(source)=obs.identity(&section,credentials.pid,uid)else{continue};
            obs.tape.call(&format!("{section}/resource"),"configure",Vec::new(),||{socket.physical.as_ref().ok_or(io::ErrorKind::NotConnected)?.set_nonblocking(true)?;Ok(Vec::new())})?;
            self.pending.insert(self.serial,Pending{socket,endpoint:pane,source,capability:reservation.capability.clone(),grant:grant.cloned(),deadline:now+Duration::from_secs(2)});
        }}
        // A borrowed backend can publish its verified pane after the launcher connects.
        // Keep admission bounded while the existing physical observation catches up.
        let mut admitted=Vec::new();let mut rejected=Vec::new();
        for (&id,pending) in &self.pending {
            if !self.accepting||now>=pending.deadline{rejected.push(id);continue}
            let section=format!("native/hooks/peer/{id}");
            let Ok(source)=obs.sample(&section,pending.source.pid)else{rejected.push(id);continue};
            if source.uid!=uid||source.process!=pending.source{rejected.push(id);continue}
            for (pane,owner) in &owners {
                let Ok(current)=obs.sample(&section,owner.pid)else{continue};
                if current.uid==uid&&current.process==*owner
                    &&obs.descendant(&section,&pending.source,owner,uid).unwrap_or(false){
                    admitted.push((id,*pane,owner.clone()));break
                }
            }
        }
        for id in rejected{self.pending.remove(&id);}
        for (id,pane,owner) in admitted {
            let pending=self.pending.remove(&id).expect("listed pending hook");
            self.peers.insert(id,Peer{endpoint:pending.endpoint,capability:pending.capability,grant:pending.grant,socket:pending.socket,pane,source:pending.source,owner,buffer:Vec::new(),output:VecDeque::new(),call:None,command:None,replying:false,deadline:pending.deadline});
        }
        let mut closed=Vec::new();for (&id,peer) in &mut self.peers{
            let section=format!("native/hooks/peer/{id}");
            let active=owners.iter().any(|(pane,owner)|*pane==peer.pane&&*owner==peer.owner&&obs.identity(&section,owner.pid,uid).is_ok_and(|current|same(&current,owner)&&obs.descendant(&section,&peer.source,owner,uid).unwrap_or(false)));
            if !active||now>=peer.deadline{closed.push(id);continue}
            let mut live=None;
            let event=obs.tape.ready(&section,"input",||{
                let socket=peer.socket.physical.as_mut()?;let mut bytes=[0;65536];
                for _ in 0..16{match socket.read(&mut bytes){Ok(0)=>return Some((value::null().encoded(),Err(io::ErrorKind::UnexpectedEof.into()))),Ok(n)=>{if n>(LIMIT+13).saturating_sub(peer.buffer.len()){return Some((value::null().encoded(),Err(io::ErrorKind::InvalidData.into())))}peer.buffer.extend_from_slice(&bytes[..n]);},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(e)=>return Some((value::null().encoded(),Err(e)))}}
                let envelopes=match crate::surface::envelopes(&mut peer.buffer){Ok(envelopes)=>envelopes,Err(e)=>return Some((value::null().encoded(),Err(e)))};
                if envelopes.is_empty(){return None}
                let output=if obs.tape.recording(){envelopes.iter().map(|e|obs.frame(e).and_then(|bytes|value::read(&bytes))).collect::<io::Result<Vec<_>>>().map(|rows|value::list(rows).encoded())}else{Ok(value::null().encoded())};
                live=Some(envelopes);Some((value::null().encoded(),output))
            })?;
            let envelopes=match event {
                None=>Vec::new(),Some((_,Err(_)))=>{closed.push(id);continue},Some((_,Ok(bytes)))=>{
                    if let Some(envelopes)=live{envelopes}else{
                        let owned=value::read(&bytes)?;let rows=value::view(&owned).array().ok_or(io::ErrorKind::InvalidData)?;
                        let mut envelopes=Vec::new();for row in rows{envelopes.push(Observations::envelope(row)?)}envelopes
                    }
                }
            };
            for envelope in envelopes{let valid=self.accepting&&matches!(&envelope,Envelope::Call(c) if c.route==0&&c.call!=0&&(c.part==commands::ChatOpen::PART||c.part==commands::MuxOpen::PART)&&peer.call.is_none()&&!peer.replying&&peer.output.is_empty());if !valid{closed.push(id);break}
                if obs.identity(&section,peer.source.pid,uid).ok().as_ref()!=Some(&peer.source){closed.push(id);break}
                if let Some(grant)=&peer.grant {
                    let valid=self.leases.iter().find(|lease|lease.grant==*grant).is_some_and(|lease|matches!(&envelope,Envelope::Call(call) if matches!(api::Command::read(call.part,call.command,&call.params),Some(api::Command::Chat(api::command::Chat::Ingest(params))) if lease.scope(false).accepts(peer.pane,&params))));
                    if !valid{closed.push(id);break}
                }
                let Envelope::Call(call)=&envelope else{unreachable!()};peer.call=Some(call.call);peer.command=Some((call.part,call.command));peer.deadline=now+Duration::from_secs(180);
                self.incoming.push_back(Incoming{part:call.part,connection:id,pane:peer.pane,source:peer.source.clone(),owner:peer.owner.clone(),capability:peer.capability.clone(),envelope});
            }
            for _ in 0..peer.output.len(){if peer.output.is_empty(){break}
                let result=obs.tape.call(&section,"write",value::unsigned(peer.output.len() as u64).encoded(),||{
                    let socket=peer.socket.physical.as_mut().ok_or(io::ErrorKind::NotConnected)?;socket.write(peer.output.make_contiguous()).map(|n|value::unsigned(n as u64).encoded())
                });
                match result{Ok(bytes)=>{let n=value::view(&value::read(&bytes)?).unsigned().ok_or(io::ErrorKind::InvalidData)? as usize;if n==0{closed.push(id);break}if n>peer.output.len(){return Err(io::ErrorKind::InvalidData.into())}drop(peer.output.drain(..n));},Err(e) if e.kind()==io::ErrorKind::WouldBlock=>break,Err(e) if e.kind()==io::ErrorKind::Interrupted=>continue,Err(_)=>{closed.push(id);break}}
            }
            if peer.replying&&peer.output.is_empty(){peer.replying=false;self.delivered.push((peer.command.expect("reply command").0,id,true));}
        }
        closed.sort_unstable();closed.dedup();for id in closed{self.close(id)}Ok(())
    }
    fn close(&mut self,id:u64){if let Some(peer)=self.peers.remove(&id){if peer.replying{self.delivered.push((peer.command.expect("reply command").0,id,false));}if let Some(call)=peer.call{self.incoming.push_back(Incoming{part:peer.command.expect("accepted command").0,connection:id,pane:peer.pane,source:peer.source,owner:peer.owner,capability:Vec::new(),envelope:Envelope::Cancel(EnvelopeCancel{route:0,call})})}}}
}
/// The same process instance (its pid and start), whatever image it runs now.
pub(crate) fn same(a:&api::SshProcess,b:&api::SshProcess)->bool{(a.pid,a.seconds,a.microseconds)==(b.pid,b.seconds,b.microseconds)}

pub fn capability()->io::Result<Vec<u8>>{let text=std::env::var(CAPABILITY).map_err(|_|io::ErrorKind::NotFound)?;if text.len()!=32{return Err(io::ErrorKind::InvalidData.into())}text.as_bytes().chunks_exact(2).map(|part|u8::from_str_radix(std::str::from_utf8(part).map_err(|_|io::ErrorKind::InvalidData)?,16).map_err(|_|io::ErrorKind::InvalidData.into())).collect()}
/// Send a current typed command and read only its matching result; external native JSON stays in the CLI.
pub fn exchange(endpoint:&Path,call:EnvelopeCall,timeout:Duration)->io::Result<Outcome>{
    exchange_on(crate::surface::connect(endpoint)?,call,timeout)
}
fn exchange_on(mut socket:UnixStream,call:EnvelopeCall,timeout:Duration)->io::Result<Outcome>{
    socket.set_read_timeout(Some(timeout))?;socket.set_write_timeout(Some(timeout))?;
    let mut bytes=Vec::new();Envelope::Call(call.clone()).write(&mut bytes);if bytes.len()>LIMIT{return Err(io::ErrorKind::InvalidData.into())}let mut frame=Vec::new();messages::wire::varint(&mut frame,bytes.len() as u64);frame.extend(bytes);socket.write_all(&frame)?;
    let deadline=Instant::now()+timeout;let mut buffer=Vec::new();for _ in 0..{socket.set_read_timeout(Some(deadline.checked_duration_since(Instant::now()).ok_or(io::ErrorKind::TimedOut)?))?;let mut bytes=[0;65536];let n=socket.read(&mut bytes)?;if n==0{return Err(io::ErrorKind::UnexpectedEof.into())}if n>(LIMIT+13).saturating_sub(buffer.len()){return Err(io::ErrorKind::InvalidData.into())}buffer.extend_from_slice(&bytes[..n]);for envelope in crate::surface::envelopes(&mut buffer)?{match envelope{Envelope::Result(result) if result.route==0&&result.call==call.call=>return Ok(result.outcome),_=>return Err(io::ErrorKind::InvalidData.into())}}}unreachable!()
}

#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct Scope {pub harness:String,pub agent:api::SshProcess,pub sources:Vec<api::SshProcess>,pub session:String,pub pane:u16,pub endpoint:PathBuf,pub capability:Vec<u8>}
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct Owner {pub helper:api::SshProcess,pub uid:u32,pub bindings:Vec<Scope>}
impl Owner {
 pub fn current(&self,uid:u32,helper:&api::SshProcess)->bool{self.uid==uid&&self.helper==*helper}
 pub fn encode(&self)->Vec<u8>{
 value::map(vec![("helper",value::bytes(&self.helper.encoded())),("uid",value::unsigned(self.uid.into())),("bindings",value::list(self.bindings.iter().map(|scope|{
 value::map(vec![("harness",value::text(&scope.harness)),("agent",value::bytes(&scope.agent.encoded())),("sources",value::list(scope.sources.iter().map(|p|value::bytes(&p.encoded())).collect())),("session",value::text(&scope.session)),("pane",value::unsigned(scope.pane.into())),("endpoint",value::bytes(scope.endpoint.as_os_str().as_bytes())),("capability",value::bytes(&scope.capability))])
 }).collect()))]).encoded()
 }
 pub fn decode(bytes:&[u8])->io::Result<Self>{
 let invalid=||io::Error::from(io::ErrorKind::InvalidData);let owned=value::read(bytes)?;let row=value::view(&owned);
 let helper=row.get("helper").and_then(View::bytes).and_then(api::SshProcess::decode).ok_or_else(invalid)?;
 let uid=row.get("uid").and_then(View::unsigned).ok_or_else(invalid)?.try_into().map_err(|_|invalid())?;
 let bindings=row.get("bindings").and_then(View::array).ok_or_else(invalid)?.map(|row|{
 let text=|key|row.get(key).and_then(View::string).map(str::to_owned).ok_or_else(invalid);
 let agent=row.get("agent").and_then(View::bytes).and_then(api::SshProcess::decode).ok_or_else(invalid)?;
 let sources=row.get("sources").and_then(View::array).ok_or_else(invalid)?.map(|v|v.bytes().and_then(api::SshProcess::decode).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
 let pane=row.get("pane").and_then(View::unsigned).ok_or_else(invalid)?.try_into().map_err(|_|invalid())?;
 let endpoint=PathBuf::from(std::ffi::OsString::from_vec(row.get("endpoint").and_then(View::bytes).ok_or_else(invalid)?.to_vec()));
 let capability=row.get("capability").and_then(View::bytes).filter(|cap|cap.len()==16).ok_or_else(invalid)?.to_vec();
 let session=text("session")?;let harness=text("harness")?;
 if !endpoint.is_absolute()||sources.is_empty()||!["codex","claude","agy"].contains(&harness.as_str())||!crate::parts::chat::hooks::uuid(&session){return Err(invalid())}
 Ok(Scope{harness,agent,sources,session,pane,endpoint,capability})
 }).collect::<io::Result<Vec<_>>>()?;Ok(Self{helper,uid,bindings})
 }
}
/// Says `text` the first time only (`once`): what fails again on every pass is said once a helper.
pub(crate) fn noted(once:&std::sync::atomic::AtomicBool,text:&str){if !once.swap(true,std::sync::atomic::Ordering::Relaxed){note!("{text}");}}
/// Tests: every hook endpoint this thread makes next is refused, as when descriptors are exhausted.
#[cfg(test)]
thread_local!{pub(crate) static RESERVE_REFUSED:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
static RESERVE:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
static ACCEPT:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
#[derive(Debug)]
struct Rejected;
impl std::fmt::Display for Rejected{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("hook context does not match its verified owner")}}
impl std::error::Error for Rejected{}
pub(crate) fn rejected(error:&io::Error)->bool{error.get_ref().is_some_and(|error|error.is::<Rejected>())}
fn unchanged(samples:&BTreeMap<u32,crate::process::Snapshot>)->io::Result<()>{for sample in samples.values(){let current=crate::process::snapshot(sample.process.pid)?;if current.process!=sample.process||current.uid!=sample.uid||current.parent!=sample.parent{return Err(io::ErrorKind::PermissionDenied.into())}}Ok(())}
pub(crate) fn rank(owners:&[Owner],uid:u32,harness:&str,session:&str,chain:&[api::SshProcess],named:Option<&api::SshProcess>)->Option<(usize,Scope)>{
 let mut selected=None;for (index,owner) in owners.iter().enumerate(){if owner.uid!=uid{continue}for scope in &owner.bindings{
 if scope.harness!=harness||scope.session!=session||!scope.sources.iter().any(|source|chain.contains(source)){continue}
 let rank=(Some(&owner.helper)!=named,index);
 if selected.as_ref().is_none_or(|(old,_)|rank<*old){selected=Some((rank,(index,scope.clone())))}
 }}selected.map(|(_,scope)|scope)
}
impl Scope {
 pub fn accepts(&self,pane:u16,params:&api::ChatIngestParams)->bool {
 pane==self.pane&&params.harness==self.harness&&params.conversation.as_ref()==Some(&self.session)
 &&params.agent.as_ref().is_none_or(|agent|self.sources.contains(agent))
 &&params.capability.len()==self.capability.len()&&params.capability.iter().zip(&self.capability).fold(0u8,|difference,(a,b)|difference|(a^b))==0
 }
}

#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct Grant {pub harness:String,pub binding:crate::chat::Binding,pub sources:Vec<api::SshProcess>}
struct Lease {grant:Grant,reservation:Reservation}
impl Lease {
    fn scope(&self,public:bool)->Scope{
        let capability=if public{&self.reservation.token}else{&self.reservation.capability};
        let endpoint=self.reservation.path.with_file_name(format!("h{}",capability.iter().map(|b|format!("{b:02x}")).collect::<String>()));
        Scope{harness:self.grant.harness.clone(),agent:self.grant.binding.process.clone(),sources:self.grant.sources.clone(),session:self.grant.binding.session.clone().expect("verified hook session"),pane:self.grant.binding.terminal,endpoint,capability:capability.clone()}
    }
}
impl Hub {
    /// The scoped live route of the requesting helper's agent, not the terminal's inherited helper.
    pub(crate) fn route(&self,binding:&crate::chat::Binding)->Option<PathBuf>{
        self.leases.iter().find(|lease|lease.grant.binding==*binding).map(|lease|lease.scope(false).endpoint)
    }
    pub(crate) fn publish(&mut self,mut grants:Vec<Grant>)->io::Result<()> {
        if !self.accepting{grants.clear()}
        let changed=self.leases.len()!=grants.len()||self.leases.iter().any(|lease|!grants.contains(&lease.grant));
        if changed {
            let expired=self.peers.iter().filter_map(|(&id,peer)|peer.grant.as_ref().is_some_and(|grant|!grants.contains(grant)).then_some(id)).collect::<Vec<_>>();
            self.pending.retain(|_,peer|peer.grant.as_ref().is_none_or(|grant|grants.contains(grant)));
            for id in expired{self.incoming.retain(|request|request.connection!=id);self.close(id)}
            self.leases.retain(|lease|grants.contains(&lease.grant));
            // A grant whose endpoint cannot be made now (descriptors exhausted) has no hooks until a later publish
            // makes it; never this helper's end.
            for grant in grants {if !self.leases.iter().any(|lease|lease.grant==grant){match self.reserve(){
                Ok(reservation)=>self.leases.push(Lease{grant,reservation}),
                Err(error)=>noted(&RESERVE,&format!("dispatch-helper: a hook endpoint could not be made: {error}")),
            }}}
            self.dirty=true;
        }
        if !self.dirty&&!self.publishing{return Ok(())}
        let root=self.root.get()?;
        if self.identity.is_none(){self.identity=Some(self.observations.identity("native/hooks/registry",root.pid,root.uid)?);}
        let owner=Owner{helper:self.identity.clone().unwrap(),uid:root.uid,bindings:self.leases.iter().map(|lease|lease.scope(false)).collect()};
        let bytes=owner.encode();let public=Owner{helper:owner.helper.clone(),uid:owner.uid,bindings:self.leases.iter().map(|lease|lease.scope(true)).collect()}.encode();let path=root.path.join("hooks");
        let query=value::map(vec![("path",value::bytes(path.as_os_str().as_bytes())),("record",value::bytes(&public))]).encoded();
        if self.publisher.is_none(){self.publisher=Some(crate::process::discovery::worker::Worker::new(self.observations.tape.clone(),"native/hooks/registry".into(),Vec::new()));}
        self.publishing=true;self.dirty=false;
        let expected=owner.helper;let uid=owner.uid;let empty=owner.bindings.is_empty();
        let result=self.publisher.as_mut().unwrap().step_with(||query.clone(),move|_,stop|{
            let result=(||->io::Result<()>{
                use crate::parts::chat::write::{self,Expected,Guard,FileIdentity,native};
                if stop.load(std::sync::atomic::Ordering::Acquire){return Err(io::ErrorKind::Interrupted.into())}
                let sample=crate::process::snapshot(expected.pid)?;if sample.uid!=uid||sample.process!=expected{return Err(io::ErrorKind::PermissionDenied.into())}
                let parent=native::private(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;let metadata=parent.metadata()?;
                if metadata.uid()!=uid||metadata.mode()&0o077!=0{return Err(io::ErrorKind::PermissionDenied.into())}
                let original=match native::open(&parent,std::ffi::OsStr::new("hooks"),None){Ok(mut file)=>{let metadata=file.metadata()?;if !metadata.is_file()||metadata.uid()!=uid||metadata.mode()&0o077!=0||metadata.nlink()!=1{return Err(io::ErrorKind::PermissionDenied.into())}let mut bytes=Vec::new();(&mut file).take(LIMIT as u64+1).read_to_end(&mut bytes)?;if bytes.len()>LIMIT{return Err(io::ErrorKind::InvalidData.into())}let record=Owner::decode(&bytes)?;if record.helper!=expected||record.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}Some((metadata,bytes))},Err(error)if error.kind()==io::ErrorKind::NotFound=>None,Err(error)=>return Err(error)};
                let guard=original.as_ref().map(|(m,_)|Guard{device:Some(m.dev()),inode:Some(m.ino()),size:Some(m.len()),..Default::default()});
                if stop.load(std::sync::atomic::Ordering::Acquire){return Err(io::ErrorKind::Interrupted.into())}
                if empty {if let Some(guard)=guard{write::remove(&path,Expected::Same(guard),original.as_ref().map(|(_,bytes)|bytes.as_slice()))?;}}
                else{write::write(&path,&bytes,0o600,guard.map_or(Expected::Absent,Expected::Same),Some(FileIdentity{device:metadata.dev(),inode:metadata.ino()}),original.as_ref().map(|(_,bytes)|bytes.as_slice()))?;}
                Ok(())
            })();
            Ok(match result{Ok(())=>Vec::new(),Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))]).encoded()})
        })?;
        if let Some((done,_))=result {self.publishing=done!=query;}
        Ok(())
    }
    pub(crate) fn finished(&mut self)->io::Result<bool>{
        self.publish(Vec::new())?;
        if self.publishing{return Ok(false)}
        if let Some(worker)=&mut self.publisher{worker.close();return worker.finished()}
        Ok(true)
    }
}


/// Resolve a current bound owner before sending any hook payload. A named startup
/// listener remains usable before discovery has published a verified binding.
/// The asking process and its ancestors of this account, up to init or the first process of another account (a Linux
/// host's sshd): the snapshot refuses that one (another uid, or /proc/<pid>/exe unreadable), which ends the chain.
fn chain(source:u32,mut snapshot:impl FnMut(u32)->io::Result<crate::process::Snapshot>)->io::Result<BTreeMap<u32,crate::process::Snapshot>>{
    let mut samples=BTreeMap::new();let mut pid=source;
    for _ in 0.. {
        if samples.contains_key(&pid){return Err(io::ErrorKind::InvalidData.into())}
        let sample=match snapshot(pid){
            Ok(sample)=>sample,
            Err(error) if error.kind()==io::ErrorKind::PermissionDenied&&!samples.is_empty()=>break,
            Err(error)=>return Err(error),
        };
        let parent=sample.parent;samples.insert(pid,sample);
        if parent<=1{break}pid=parent;
    }
    Ok(samples)
}

fn endpoint_capability(path:&Path)->io::Result<Vec<u8>> {
    let name=path.file_name().and_then(|name|name.to_str()).and_then(|name|name.strip_prefix('h')).filter(|name|name.len()==32).ok_or(io::ErrorKind::InvalidInput)?;
    name.as_bytes().chunks_exact(2).map(|pair|std::str::from_utf8(pair).ok().and_then(|pair|u8::from_str_radix(pair,16).ok()).ok_or_else(||io::ErrorKind::InvalidInput.into())).collect()
}

pub fn forward(named:Option<&Path>,explicit:bool,mut params:api::ChatIngestParams,timeout:Duration)->io::Result<Outcome>{
    use crate::parts::chat::write::native;
    let uid=crate::process::uid();
    let samples=chain(params.source.pid,crate::process::snapshot)?;
    if samples.get(&params.source.pid).is_none_or(|sample|sample.process!=params.source){return Err(io::ErrorKind::PermissionDenied.into())}
    // A command-line route is the helper that requested a read (019 sender::owner).
    // Its own listener still checks same-account ancestry and the live pane/grant before admission.
    if explicit {
        let path=named.ok_or(io::ErrorKind::InvalidInput)?;
        let (socket,_)=connected(path,None,uid)?;
        params.capability=endpoint_capability(path)?;
        unchanged(&samples)?;
        return exchange_on(socket,EnvelopeCall{route:0,call:1,part:commands::ChatIngest::PART,command:commands::ChatIngest::ID,params:params.encoded()},timeout)
    }
    let chain=samples.values().map(|sample|sample.process.clone()).collect::<Vec<_>>();
    let mut inherited=None;
    if let Some(path)=named {
        match connected(path,None,uid) {
            Ok(pair)=>inherited=Some(pair),
            Err(error)if matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::ConnectionRefused)=>{},
            Err(error)=>return Err(error),
        }
    }
    let root=std::env::var_os("DISPATCH_TEST_ROOT").map(PathBuf::from);
    let roots=crate::home_variable().map(PathBuf::from).or_else(||root.clone()).map(|home|crate::native::Startup::registry(&home,root.as_deref()));
    let named_directory=named.and_then(|path|path.parent()).and_then(|path|native::pinned(path).ok()).and_then(|file|file.metadata().ok()).map(|m|(m.dev(),m.ino()));
    let mut preferred=None;let mut owners=Vec::new();
    for root in roots {
        let Ok(directory)=native::pinned(&root)else{continue};
        let metadata=directory.metadata()?;if metadata.uid()!=uid||metadata.mode()&0o077!=0{continue}
        let Ok(entries)=std::fs::read_dir(&root)else{continue};let mut names=entries.filter_map(Result::ok).map(|entry|entry.file_name()).collect::<Vec<_>>();names.sort();
        for name in names {
            let record=(||->io::Result<Owner>{
                let folder=native::folder(&directory,&name)?;let before=folder.metadata()?;
                if before.uid()!=uid||before.mode()&0o077!=0{return Err(io::ErrorKind::PermissionDenied.into())}
                let mut file=native::open(&folder,std::ffi::OsStr::new("hooks"),None)?;let metadata=file.metadata()?;
                if !metadata.is_file()||metadata.uid()!=uid||metadata.mode()&0o077!=0||metadata.nlink()!=1||metadata.len()>LIMIT as u64{return Err(io::ErrorKind::PermissionDenied.into())}
                let mut bytes=Vec::new();(&mut file).take(LIMIT as u64+1).read_to_end(&mut bytes)?;let after=file.metadata()?;
                if bytes.len()>LIMIT||crate::process::registration::metadata(&metadata)!=crate::process::registration::metadata(&after){return Err(io::ErrorKind::InvalidData.into())}
                let owner=Owner::decode(&bytes)?;let sample=crate::process::snapshot(owner.helper.pid)?;
                if !owner.current(uid,&sample.process)||sample.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
                for scope in &owner.bindings {
                    let endpoint=native::pinned(scope.endpoint.parent().ok_or(io::ErrorKind::InvalidData)?)?.metadata()?;
                    if (endpoint.dev(),endpoint.ino())!=(before.dev(),before.ino()){return Err(io::ErrorKind::PermissionDenied.into())}
                    let agent=crate::process::snapshot(scope.agent.pid)?;if agent.uid!=uid||agent.process!=scope.agent{return Err(io::ErrorKind::PermissionDenied.into())}
                }
                let current=native::pinned(&root.join(&name))?.metadata()?;
                if (before.dev(),before.ino())!=(current.dev(),current.ino()){return Err(io::ErrorKind::PermissionDenied.into())}
                if inherited.as_ref().is_some_and(|(_,peer)|*peer==owner.helper)&&named_directory==Some((before.dev(),before.ino())){preferred=Some(owner.helper.clone());}
                Ok(owner)
            })();
            if let Ok(owner)=record {if !owners.iter().any(|old:&Owner|old.helper==owner.helper){owners.push(owner)}}
        }
    }
    // Every published candidate is bound. The inherited helper only breaks ties
    // between those verified bindings, never overrides one with an unbound route.
    let selected=params.conversation.as_deref().and_then(|session|rank(&owners,uid,&params.harness,session,&chain,preferred.as_ref()));
    if selected.is_none()&&params.conversation.as_deref().is_some_and(|session|owners.iter().any(|owner|owner.uid==uid&&owner.bindings.iter().any(|scope|scope.harness==params.harness&&scope.session!=session&&scope.sources.iter().any(|source|chain.contains(source))))){
        unchanged(&samples)?;return Err(io::Error::new(io::ErrorKind::PermissionDenied,Rejected))
    }
    let socket=if let Some((index,scope))=selected {
        let (socket,_)=connected(&scope.endpoint,Some(&owners[index].helper),uid)?;
        params.capability=scope.capability;socket
    }else{match inherited{Some((socket,_))=>socket,None=>return Err(io::ErrorKind::NotFound.into())}};
    unchanged(&samples)?;
    if params.capability.len()!=16{return Err(io::ErrorKind::PermissionDenied.into())}
    exchange_on(socket,EnvelopeCall{route:0,call:1,part:commands::ChatIngest::PART,command:commands::ChatIngest::ID,params:params.encoded()},timeout)
}
fn connected(path:&Path,expected:Option<&api::SshProcess>,uid:u32)->io::Result<(UnixStream,api::SshProcess)>{
    use crate::parts::chat::write::native;
    let parent=path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let folder=native::pinned(parent)?;let directory=folder.metadata()?;
    let before=std::fs::symlink_metadata(path)?;
    if directory.uid()!=uid||directory.mode()&0o077!=0||!before.file_type().is_socket()||before.uid()!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
    let socket=crate::surface::connect(path)?;
    let credentials=crate::process::credentials(socket.as_raw_fd())?;
    if credentials.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
    let sample=crate::process::snapshot(credentials.pid)?;
    if sample.uid!=uid||expected.is_some_and(|expected|*expected!=sample.process){return Err(io::ErrorKind::PermissionDenied.into())}
    let after=std::fs::symlink_metadata(path)?;let current=native::pinned(parent)?.metadata()?;
    if (before.dev(),before.ino())!=(after.dev(),after.ino())||(directory.dev(),directory.ino())!=(current.dev(),current.ino())||crate::process::snapshot(credentials.pid)?!=sample{return Err(io::ErrorKind::PermissionDenied.into())}
    Ok((socket,sample.process))
}

#[cfg(test)]
#[path = "hooks.test.rs"]
mod tests;
