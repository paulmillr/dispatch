//! Stock mosh carries a view of one SSH-owned login, never a second shell or the command protocol.
use super::{Part,helper::Helper,mux,pty,work::Worker};
use crate::{surface::{self,Link,Out,Peer,Reactor},io::Resource,value};
use messages::api::{self,Call,Outcome,commands};
use std::{io,fs::File,os::{fd::AsRawFd,unix::net::{UnixListener,UnixStream}},path::PathBuf,rc::Rc};

pub(crate) struct Mosh {
    helper:Helper, owner:Rc<mux::Client>, worker:Option<Worker<io::Result<Vec<u8>>>>,
    pending:Option<u64>, listener:Option<Resource<UnixListener>>, directory:Option<Resource<File>>,
    link:Option<surface::Pipe>, reactor:Option<Box<Reactor>>, path:Option<PathBuf>,
    /// When the view began to end; its nested reactor closes over the passes after that (`wind`).
    ending:Option<u64>,
}
/// How long a view's own cleanup may take, ms, before it is ended where it is (`Reactor::abandon`).
const VIEW_CLOSE:u64=5_000;
impl Mosh {
    pub(crate) fn new(helper:Helper,owner:Rc<mux::Client>)->Self{Self{helper,owner,worker:None,pending:None,listener:None,directory:None,link:None,reactor:None,path:None,ending:None}}
    fn open(&mut self,call:u64,p:api::MoshOpenParams)->io::Result<()> {
        if !self.owner.owns(&self.helper,p.pane){return Err(io::Error::other("stock mosh may only view this connection's own login"))}
        if self.path.is_some()||self.reactor.is_some(){return Err(io::Error::other("stock mosh already owns this login's view"))}
        if let Some(port)=&p.port{crate::udp::bind::ports(port)?;}
        let startup=self.helper.native().borrow().startup.clone();let context=startup.context()?;
        let root=super::Startup::registry(&self.helper.home(),context.root.as_deref()).join(context.pid.to_string());
        let path=root.join(format!("mosh-{}.sock",self.owner.source));let tape=self.helper.tape();
        let fs=crate::io::Filesystem{tape:tape.clone(),section:"mosh/fs".into()};fs.mkdir(&root,0o700,true)?;
        let mut directory=Resource::create(tape.clone(),"mosh/directory".into(),Vec::new(),||File::open(&root))?;
        let address=directory.effect("address",value::null(),|dir|Ok(surface::outside(&path,dir).as_os_str().as_encoded_bytes().to_vec()),|bytes|Ok(PathBuf::from(std::ffi::OsString::from(String::from_utf8(bytes.to_vec()).map_err(|_|io::ErrorKind::InvalidData)?))))?;
        self.listener=Some(Resource::create(tape.clone(),"mosh/listener".into(),Vec::new(),||{
            let listener=UnixListener::bind(&address)?;listener.set_nonblocking(true)?;Ok(listener)
        })?);self.path=Some(path.clone());self.directory=Some(directory);fs.permissions(&path,0o600)?;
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
    /// The view ends, however that comes (its peer gone, its link or its nested reactor failing, the client that opened
    /// it closing): its link, listener and socket go at once, its nested reactor's cleanup starts and runs over the next
    /// passes (`wind`). It ends this view only.
    fn leave(&mut self,now:u64)->io::Result<()> {
        if let Some(mut link)=self.link.take(){link.end(now);}self.listener.take();
        if let Some(path)=self.path.take(){let fs=crate::io::Filesystem{tape:self.helper.tape(),section:"mosh/fs".into()};let _=fs.remove(&path);}
        self.directory.take();
        if self.reactor.is_some()&&self.ending.is_none(){self.ending=Some(now);return self.wind(now,&[])}
        Ok(())
    }
    /// One pass of an ending view's cleanup, with its nested reactor's readiness (none on the first). That reactor closes
    /// as a reset, never as an end: its parts share the helper's terminals, tmux and herdr clients and owners with the
    /// helper's own client, and an end would end every tmux client, hang up every terminal and release those owners; its
    /// `end` also asserts that the close finished. A close that fails, or has not finished in `VIEW_CLOSE`, ends the view
    /// where it is (a replay's failure is its recording's).
    fn wind(&mut self,now:u64,ready:&[(bool,bool)])->io::Result<()> {
        let (Some(reactor),Some(since))=(&mut self.reactor,self.ending) else{return Ok(())};
        let count=reactor.descriptors().len();
        let ready=if ready.len()==count{ready.to_vec()}else{vec![(false,false);count]};
        // What the view's parts say as they close has no reader: the view's link has ended.
        match reactor.close(super::Close::Reset,now,&ready){
            Ok((true,_))=>{reactor.end(now);if let Err(error)=reactor.finish(){note!("dispatch-helper: the mosh view ended: {error}");}}
            Ok((false,_)) if now<since.saturating_add(VIEW_CLOSE)=>return Ok(()),
            Ok((false,_))=>{note!("dispatch-helper: the mosh view's cleanup did not finish in time; it ends where it is");reactor.abandon(now);}
            Err(error) if self.helper.tape().replaying()=>return Err(error),
            Err(error)=>{note!("dispatch-helper: the mosh view's cleanup failed: {error}");reactor.abandon(now);}
        }
        self.reactor=None;self.ending=None;Ok(())
    }
}
impl Part for Mosh {
    fn id(&self)->u16{commands::MoshOpen::PART}
    fn owns_terminal(&self,id:u16,p:&[u8])->bool{id==commands::MoshOpen::ID&&api::MoshOpenParams::decode(p).is_some_and(|p|self.owner.owns(&self.helper,p.pane))}
    fn call(&mut self,call:u64,id:u16,p:&[u8],now:u64,out:&mut Out){
        if id!=commands::MoshOpen::ID{return out.result(0,call,Outcome::Unsupported)}
        let viewing=self.path.is_some()||self.reactor.is_some();
        match api::MoshOpenParams::decode(p).ok_or_else(||io::Error::other("mosh.open params do not read")).and_then(|p|self.open(call,p)){Ok(())=>{},Err(e)=>{
            // What an open that failed part way made ends with it; a view already there stays.
            if !viewing{if let Err(error)=self.leave(now){note!("dispatch-helper: the mosh view's cleanup failed: {error}");}}
            out.error(0,call,e.to_string())
        }}
    }
    fn descriptors(&mut self)->Vec<(crate::io::Descriptor,bool,bool)>{
        let mut fds=self.worker.as_ref().and_then(Worker::descriptor).into_iter().map(|(d,w)|(d,true,w)).collect::<Vec<_>>();
        fds.extend(self.listener.iter().flat_map(|l|l.descriptor.clone().map(|d|(d,true,false))));
        fds.extend(self.link.iter().flat_map(|l|l.descriptors()));
        if let Some(reactor)=&mut self.reactor{fds.extend(reactor.descriptors());}fds
    }
    fn deadline(&self,now:u64)->Option<u64>{(self.link.is_some()||self.ending.is_some()).then_some(now+16)}
    fn step(&mut self,now:u64,ready:&[(bool,bool)],out:&mut Out)->io::Result<()> {
        let mut offset=usize::from(self.worker.as_ref().and_then(Worker::descriptor).is_some());
        if let Some(worker)=&mut self.worker{let mut done=Vec::new();worker.drain(|v|done.push(v))?;for d in done{if let Some(call)=self.pending.take(){match d.value{Some(Ok(bytes))=>out.result(0,call,Outcome::Ok(bytes)),Some(Err(e))=>out.error(0,call,e.to_string()),None=>out.error(0,call,"stock mosh opening cancelled")}}}}
        if self.ending.is_some(){return self.wind(now,ready.get(offset..).unwrap_or(&[]))}
        if let Some(listener)=&mut self.listener{
            if self.link.is_none()&&ready.get(offset).is_some_and(|r|r.0){
                let tape=self.helper.tape();
                // A view that cannot be taken (descriptors exhausted, the connection gone) ends this view, not the
                // helper; one not there yet is taken on a later pass. A replay's error is its recording's.
                let accepted=(||->io::Result<surface::Pipe>{
                    let mut socket=Resource::create(tape.clone(),"mosh/view".into(),Vec::new(),||listener.physical.as_mut().ok_or(io::ErrorKind::NotConnected)?.accept().map(|(s,_)|s))?;
                    let inputs=self.helper.native().borrow().startup.inputs();let physical=socket.physical.take();socket.close(||{})?;
                    Ok(if let Some(socket)=physical{let mut pipe=surface::pipe(socket)?;pipe.record(&tape,"mosh/link",&inputs)?;pipe}else{
                        #[cfg(feature="capture")] {surface::Pipe::replayed(&tape,"mosh/link",false,&inputs)?}
                        #[cfg(not(feature="capture"))] {return Err(io::ErrorKind::NotConnected.into())}
                    })
                })();
                match accepted {
                    Ok(pipe)=>self.link=Some(pipe),
                    Err(error) if tape.replaying()=>return Err(error),
                    Err(error) if matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>return Ok(()),
                    Err(error)=>{note!("dispatch-helper: the mosh view was not taken: {error}");return self.leave(now)}
                }
            }offset+=1;
        }
        let Some(link)=&mut self.link else{return Ok(())};let count=link.descriptors().len();
        let slots=vec![(false,false);count];let seen=ready.get(offset..offset+count).unwrap_or(&slots);
        // The view's link failing (mosh-view gone: a reset, a broken pipe) or its nested reactor failing ends this view,
        // said, never the helper (a replay's error is its recording's).
        let replaying=self.helper.tape().replaying();
        let got=match link.receive(now,seen){Ok(Some(got))=>got,Ok(None)=>return self.leave(now),
            Err(error) if replaying=>return Err(error),
            Err(error)=>{note!("dispatch-helper: the mosh view's link failed: {error}");return self.leave(now)}};offset+=count;
        if let Some(reactor)=&mut self.reactor{
            let fds=reactor.descriptors();let empty=vec![(false,false);fds.len()];let ready=ready.get(offset..).filter(|r|r.len()==fds.len()).unwrap_or(&empty);
            let timing=reactor.network(link.rto(),link.report());link.timing(&timing);reactor.busy(link.busy());
            let sent=reactor.step(now,got,ready,|class|link.budget(now,class)).and_then(|output|link.send(now,output));
            match sent{Ok(())=>{},Err(error) if replaying=>return Err(error),
                Err(error)=>{note!("dispatch-helper: the mosh view failed: {error}");return self.leave(now)}}
        }Ok(())
    }

    fn close(&mut self,_reason:super::Close,now:u64,out:&mut Out)->io::Result<bool>{
        if let Some(call)=self.pending.take(){out.error(0,call,"stock mosh opening cancelled");}
        // The view's own cleanup runs in the passes of this close (`step`); it ends this view only.
        self.leave(now)?;
        if let Some(worker)=&mut self.worker{worker.close()?;worker.drain(|_|{})?;if !worker.finish()?{return Ok(false)}}self.worker=None;Ok(self.reactor.is_none())
    }
    fn end(&mut self,now:u64){
        if let Err(error)=self.leave(now){note!("dispatch-helper: the mosh view's cleanup failed: {error}");}
        if let Some(mut reactor)=self.reactor.take(){reactor.abandon(now);}self.ending=None;
    }
}

#[test]
fn stock_mosh_refuses_a_foreign_pane_before_starting_a_server(){
    if isolation::isolated(){return}
    let helper=Helper::fixture(true);let owner=mux::Client::new(&helper);let mut mosh=Mosh::new(helper,owner);
    let error=mosh.open(1,api::MoshOpenParams{pane:65535,..Default::default()}).unwrap_err();
    assert!(error.to_string().contains("own login"));assert!(mosh.worker.is_none());assert!(mosh.path.is_none());
}

/// A view's end, however it comes (its peer gone, the client that opened it closing), ends that view alone: the
/// terminals, the tmux and herdr clients and the hook endpoint it shares with the helper's own client stay theirs, and
/// nothing in it ends the helper.
#[test]
fn a_views_end_leaves_what_it_shares_with_the_helper(){
    if isolation::isolated(){return}
    use messages::api::Envelope;
    let helper=Helper::fixture(true);*helper.policy().borrow_mut()=Some(Default::default());
    let owner=mux::Client::new(&helper);
    let mut app=mux::Mux::new(helper.clone(),Default::default(),owner.clone()).unwrap();
    let mut out=Out::default();
    app.call(1,commands::MuxCreate::ID,&api::MuxCreateParams{login:Some(true),..Default::default()}.encoded(),0,&mut out);
    let pane=std::mem::take(&mut out.envelopes).into_iter().find_map(|e|match e{
        Envelope::Result(r) if r.call==1=>match r.outcome{Outcome::Ok(bytes)=>commands::MuxCreate::read_result(&bytes).map(|r|r.pane),_=>None},_=>None,
    }).expect("a login terminal");
    let start=std::time::Instant::now();let now=||start.elapsed().as_millis() as u64;
    for client_closing in [false,true]{
        let mut mosh=Mosh::new(helper.clone(),owner.clone());
        let client=mux::Client::viewing(&helper,pane);
        let parts=vec![Box::new(mux::Mux::new(helper.clone(),Default::default(),client.clone()).unwrap()) as Box<dyn Part>,Box::new(pty::Pty::new(helper.clone(),client))];
        let mut reactor=Reactor::new(parts,Peer::Ssh);reactor.permissions(helper.policy());mosh.reactor=Some(Box::new(reactor));
        let (near,far)=UnixStream::pair().unwrap();near.set_nonblocking(true).unwrap();
        mosh.link=Some(surface::pipe(near).unwrap());
        // Its peer gone: the link reads its end. Its client closing: the link is still there.
        let far=(!client_closing).then_some(far);drop(far);
        let mut closed=false;
        for pass in 0.. {
            assert!(start.elapsed().as_secs()<20,"the view did not end");
            let fds=mosh.descriptors();let ready=fds.iter().enumerate().map(|(index,(_,read,_))|(index==0&&*read,false)).collect::<Vec<_>>();
            mosh.step(now(),&ready,&mut out).unwrap();
            if client_closing{closed=mosh.close(super::Close::End,now(),&mut out).unwrap();if closed{mosh.end(now());}}
            else if pass>0&&mosh.link.is_none(){closed=mosh.reactor.is_none();}
            if closed{break}
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let native=helper.native();let native=native.borrow();
        assert!(!native.hung_up(pane),"a view's end hung up the helper's terminal");
        assert!(native.hooks.accepting(),"a view's end paused the helper's hook endpoint");
        assert_eq!(owner.terminal(&native),Some(pane));
    }
}
