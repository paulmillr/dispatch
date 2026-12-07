//! Stock mosh carries a view of one SSH-owned login, never a second shell or the command protocol.
use super::{Part,helper::Helper,mux,pty,work::Worker};
use crate::{surface::{self,Link,Out,Peer,Reactor},io::Resource,value};
use messages::api::{self,Call,Outcome,commands};
use std::{io,fs::File,os::{fd::AsRawFd,unix::net::{UnixListener,UnixStream}},path::PathBuf,rc::Rc};

pub(crate) struct Mosh {
    helper:Helper, owner:Rc<mux::Client>, worker:Option<Worker<io::Result<Vec<u8>>>>,
    pending:Option<u64>, listener:Option<Resource<UnixListener>>, directory:Option<Resource<File>>,
    link:Option<surface::Pipe>, reactor:Option<Box<Reactor>>, path:Option<PathBuf>,
}
impl Mosh {
    pub(crate) fn new(helper:Helper,owner:Rc<mux::Client>)->Self{Self{helper,owner,worker:None,pending:None,listener:None,directory:None,link:None,reactor:None,path:None}}
    fn open(&mut self,call:u64,p:api::MoshOpenParams)->io::Result<()> {
        if !self.owner.owns(&self.helper,p.pane){return Err(io::Error::other("stock mosh may only view this connection's own login"))}
        if self.path.is_some(){return Err(io::Error::other("stock mosh already owns this login's view"))}
        if let Some(port)=&p.port{crate::udp::bind::ports(port)?;}
        let startup=self.helper.native().borrow().startup.clone();let context=startup.context()?;
        let root=super::Startup::registry(&self.helper.home(),context.root.as_deref()).join(context.pid.to_string());
        let path=root.join(format!("mosh-{}.sock",self.owner.source));let tape=self.helper.tape();
        let fs=crate::io::Filesystem{tape:tape.clone(),section:"mosh/fs".into()};fs.mkdir(&root,0o700,true)?;
        let mut directory=Resource::create(tape.clone(),"mosh/directory".into(),Vec::new(),||File::open(&root))?;
        let address=directory.effect("address",value::null(),|dir|Ok(surface::outside(&path,dir).as_os_str().as_encoded_bytes().to_vec()),|bytes|Ok(PathBuf::from(std::ffi::OsString::from(String::from_utf8(bytes.to_vec()).map_err(|_|io::ErrorKind::InvalidData)?))))?;
        self.listener=Some(Resource::create(tape.clone(),"mosh/listener".into(),Vec::new(),||{
            let listener=UnixListener::bind(&address)?;listener.set_nonblocking(true)?;Ok(listener)
        })?);fs.permissions(&path,0o600)?;self.path=Some(path);self.directory=Some(directory);
        let client=mux::Client::viewing(&self.helper,p.pane);
        let parts=vec![Box::new(mux::Mux::new(self.helper.clone(),Default::default(),client.clone())?) as Box<dyn Part>,Box::new(pty::Pty::new(self.helper.clone(),client))];
        let mut reactor=Reactor::new(parts,Peer::Ssh);reactor.permissions(self.helper.policy());self.reactor=Some(Box::new(reactor));
        let image=context.image.clone();let pane=p.pane;let request=p.encoded();
        self.worker=Some(Worker::new(1,1,tape.clone(),"mosh/jobs".into())?);
        self.worker.as_mut().unwrap().submit(1,move||tape.call("mosh/server","start",request,||{
            let mut cmd=std::process::Command::new("mosh-server");cmd.args(["new","-c","256","-l","LANG=C.UTF-8"]);
            if let Some(port)=p.port{cmd.args(["-p",&port]);}
            if let Some(bind)=p.bind.filter(|v|v!="any"){let bind=if bind=="ssh"{std::env::var("SSH_CONNECTION").ok().and_then(|v|v.split_whitespace().nth(2).map(String::from))}else{Some(bind)};if let Some(bind)=bind{cmd.args(["-i",&bind]);}}
            let output=cmd.arg("--").arg(image).arg("mosh-view").arg(address).arg(pane.to_string()).output()?;
            if !output.status.success(){return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).into_owned()))}
            let connect=String::from_utf8_lossy(&output.stdout).lines().find_map(ssp::mosh::connect::Connect::parse).ok_or_else(||io::Error::other("stock mosh-server returned no connection"))?.map_err(|_|io::Error::other("invalid stock mosh-server connection"))?;
            Ok(api::MoshServer{port:connect.port,key:connect.key.0.to_vec()}.encoded())
        }))?;self.pending=Some(call);Ok(())
    }
    fn cleanup(&mut self,now:u64)->io::Result<()> {
        if let Some(mut reactor)=self.reactor.take(){reactor.end(now);reactor.finish()?;}
        if let Some(mut link)=self.link.take(){link.end(now);}self.listener.take();
        if let Some(path)=self.path.take(){let fs=crate::io::Filesystem{tape:self.helper.tape(),section:"mosh/fs".into()};let _=fs.remove(&path);}
        self.directory.take();Ok(())
    }
}
impl Part for Mosh {
    fn id(&self)->u16{commands::MoshOpen::PART}
    fn owns_terminal(&self,id:u16,p:&[u8])->bool{id==commands::MoshOpen::ID&&api::MoshOpenParams::decode(p).is_some_and(|p|self.owner.owns(&self.helper,p.pane))}
    fn call(&mut self,call:u64,id:u16,p:&[u8],_now:u64,out:&mut Out){
        if id!=commands::MoshOpen::ID{return out.result(0,call,Outcome::Unsupported)}
        match api::MoshOpenParams::decode(p).ok_or_else(||io::Error::other("mosh.open params do not read")).and_then(|p|self.open(call,p)){Ok(())=>{},Err(e)=>out.error(0,call,e.to_string())}
    }
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{
        let mut fds=self.worker.as_ref().and_then(Worker::descriptor).into_iter().map(|(d,w)|(d,true,w)).collect::<Vec<_>>();
        fds.extend(self.listener.iter().flat_map(|l|l.descriptor.clone().map(|d|(d,true,false))));
        fds.extend(self.link.iter().flat_map(|l|l.descriptors()));
        if let Some(reactor)=&mut self.reactor{fds.extend(reactor.descriptors());}fds
    }
    fn deadline(&self,now:u64)->Option<u64>{self.link.as_ref().map(|_|now+16)}
    fn step(&mut self,now:u64,ready:&[(bool,bool)],out:&mut Out)->io::Result<()> {
        let mut offset=usize::from(self.worker.as_ref().and_then(Worker::descriptor).is_some());
        if let Some(worker)=&mut self.worker{let mut done=Vec::new();worker.drain(|v|done.push(v))?;for d in done{if let Some(call)=self.pending.take(){match d.value{Some(Ok(bytes))=>out.result(0,call,Outcome::Ok(bytes)),Some(Err(e))=>out.error(0,call,e.to_string()),None=>out.error(0,call,"stock mosh opening cancelled")}}}}
        if let Some(listener)=&mut self.listener{
            if self.link.is_none()&&ready.get(offset).is_some_and(|r|r.0){
                let tape=self.helper.tape();let mut socket=Resource::create(tape.clone(),"mosh/view".into(),Vec::new(),||listener.physical.as_mut().ok_or(io::ErrorKind::NotConnected)?.accept().map(|(s,_)|s))?;
                let inputs=self.helper.native().borrow().startup.inputs();let physical=socket.physical.take();socket.close(||{})?;
                self.link=Some(if let Some(socket)=physical{let mut pipe=surface::pipe(socket)?;pipe.record(&tape,"mosh/link",&inputs)?;pipe}else{
                    #[cfg(feature="capture")] {surface::Pipe::replayed(&tape,"mosh/link",false,&inputs)?}
                    #[cfg(not(feature="capture"))] {return Err(io::ErrorKind::NotConnected.into())}
                });
            }offset+=1;
        }
        let Some(link)=&mut self.link else{return Ok(())};let count=link.descriptors().len();
        let slots=vec![(false,false);count];let seen=ready.get(offset..offset+count).unwrap_or(&slots);
        let Some(got)=link.receive(now,seen)?else{return self.cleanup(now)};offset+=count;
        if let Some(reactor)=&mut self.reactor{
            let fds=reactor.descriptors();let empty=vec![(false,false);fds.len()];let ready=ready.get(offset..).filter(|r|r.len()==fds.len()).unwrap_or(&empty);
            let timing=reactor.network(link.rto(),link.report());link.timing(&timing);reactor.busy(link.busy());
            let output=reactor.step(now,got,ready,|class|link.budget(now,class))?;link.send(now,output)?;
        }Ok(())
    }

    fn close(&mut self,_reason:super::Close,now:u64,out:&mut Out)->io::Result<bool>{
        if let Some(call)=self.pending.take(){out.error(0,call,"stock mosh opening cancelled");}
        if let Some(worker)=&mut self.worker{worker.close()?;worker.drain(|_|{})?;if !worker.finish()?{return Ok(false)}}self.worker=None;self.cleanup(now)?;Ok(true)
    }
    fn end(&mut self,now:u64){let _=self.cleanup(now);}
}

#[test]
fn stock_mosh_refuses_a_foreign_pane_before_starting_a_server(){
    if isolation::isolated(){return}
    let helper=Helper::fixture(true);let owner=mux::Client::new(&helper);let mut mosh=Mosh::new(helper,owner);
    let error=mosh.open(1,api::MoshOpenParams{pane:65535,..Default::default()}).unwrap_err();
    assert!(error.to_string().contains("own login"));assert!(mosh.worker.is_none());assert!(mosh.path.is_none());
}
