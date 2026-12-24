//! The terminal and the app share one remote helper pane, through stock mosh and SSH respectively.
use super::*;
use messages::api::{self as a,commands as c,Outcome,Envelope,notify};
use std::{io,process::{Command,Child},os::fd::AsRawFd};
struct Running(Child);
impl Drop for Running{fn drop(&mut self){if matches!(self.0.try_wait(),Ok(None)){let _=self.0.kill();let _=self.0.wait();}}}

pub(crate) fn terminal(client:&mut Client,command:Option<String>,environment:Option<Vec<String>>,mut opened:a::SshOpened,options:&Mosh,peer:std::net::IpAddr)->io::Result<Disposition>{
    let notes=interop::sys::catch(&[interop::sys::SIGHUP,interop::sys::SIGTERM])?;
    let(pane,_)=create(client,command,environment,&notes)?;
    let call=client.send::<c::MoshOpen>(a::MoshOpenParams{pane,port:options.options.get("port").cloned(),bind:options.options.get("bind-server").cloned()})?;
    let by=ms(client.start)+30_000;
    let server=loop{
        if ms(client.start)>=by{return Err(io::Error::new(io::ErrorKind::TimedOut,"remote helper did not answer stock mosh opening"))}
        let Some((got,_))=client.poll(&[(notes.as_raw_fd(),false)],Some(by))?else{return Err(io::ErrorKind::UnexpectedEof.into())};
        if !interop::sys::caught(&notes).is_empty(){return Err(io::ErrorKind::Interrupted.into())}
        if let Some(result)=got.into_iter().find_map(|e|if let Envelope::Result(r)=e&&r.call==call{Some(r.outcome)}else{None}){
            break offered(result, options.options.get("port").map(String::as_str))?;
        }
    };
    let key:ssp::mosh::Key=ssp::mosh::Key(server.key.try_into().map_err(|_|io::ErrorKind::InvalidData)?);
    // Raw before announcing the pane: a caller may type as soon as ssh.opened is heard.
    let raw=interop::sys::Raw::enter(0)?;
    let mut cmd=Command::new(std::env::current_exe()?);cmd.args(["mosh-client",&peer.to_string(),&server.port.to_string()]).env("MOSH_KEY",key.to_string());
    let lent=interop::sys::Foreground::lend(&mut cmd,0);let mut child=Running(cmd.spawn()?);
    opened.terminal=Some(pane);let query=client.send::<c::MuxProcess>(a::MuxProcessParams{pane})?;
    if let Some(held)=client.door.held.take()&&!held.is_empty(){use crate::surface::Link;let now=ms(client.start);client.observed().send(now,held)?;}
    let mut linked=true;
    loop{
        if let Some(status)=child.0.try_wait()?{drop(lent);drop(raw);if linked{client.release()?;}return Ok(Disposition::Exited(status.code().unwrap_or(1)))}
        // SSH commands can finish before stock mosh acknowledges its server's shutdown. The terminal owns its end.
        let got=if linked{match client.poll(&[(notes.as_raw_fd(),false)],Some(ms(client.start)+50))?{Some((got,_))=>got,None=>{linked=false;Vec::new()}}}else{
            let mut fds=client.door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<io::Result<Vec<_>>>()?;let count=fds.len();fds.push((notes.as_raw_fd(),true,false));
            let ready=crate::io::wait_on(&fds,Some(50));for envelope in client.door.step(ms(client.start),&ready[..count]){if let Envelope::Call(c)=envelope&&let Some(parent)=&mut client.door.parent{use crate::surface::Link;parent.send(ms(client.start),vec![Envelope::Result(a::EnvelopeResult{route:c.route,call:c.call,outcome:Outcome::Error("SSH command connection ended; mosh terminal remains open".into())})])?;}}Vec::new()
        };
        for signal in interop::sys::caught(&notes){crate::ssh::signal(child.0.id(),signal)?;}
        if client.door.closed{return Err(io::ErrorKind::Interrupted.into())}
        for e in got{if let Envelope::Result(r)=e&&r.call==query{opened.shell=match r.outcome{Outcome::Ok(bytes)=>c::MuxProcess::read_result(&bytes).and_then(|p|p.process),_=>None};client.say(&a::Notify::Ssh(notify::Ssh::Opened(opened.clone())))?;}}
    }
}

/// Stock mosh-server runs this view locally beside the owning helper: the normal generated envelope protocol.
pub(crate) fn view(args:&[std::ffi::OsString])->io::Result<i32>{
    let [path,pane]=args else{return Err(io::ErrorKind::InvalidInput.into())};let pane=pane.to_str().and_then(|p|p.parse().ok()).ok_or(io::ErrorKind::InvalidInput)?;
    let path=std::path::Path::new(path);let (_directory,address)=crate::surface::socket(path)?;
    let stream=std::os::unix::net::UnixStream::connect(address)?;
    let mut client=Client{remote:crate::relay::Remote::Attached(crate::surface::pipe(stream)?),start:Instant::now(),serial:CALLS,pty:None,mux:None,journal:journal::Journal::open()?,door:Default::default(),owed:Default::default()};
    let result=super::terminal_at(&mut client,None,None,a::SshOpened::default(),Some(pane));
    if let Some(release)=client.remote.close(ms(client.start))?{release()?;}
    result.map(|d|match d{Disposition::Exited(code)=>code,Disposition::Detached=>0})
}

fn offered(result:Outcome, requested:Option<&str>)->io::Result<a::MoshServer>{match result{
    Outcome::Ok(bytes)=>{
        let range = crate::udp::bind::ports(requested.unwrap_or("60000:61000"))?;
        c::MoshOpen::read_result(&bytes).filter(|s| range.contains(&s.port)).ok_or_else(||io::ErrorKind::InvalidData.into())
    }
    Outcome::Error(why)=>Err(io::Error::other(why)),_=>Err(io::Error::other("stock mosh opening failed"))
}}

#[test]
fn mosh_offer_must_match_requested_ports() {
    let reply = |port| Outcome::Ok(a::MoshServer { port, key: vec![1; 16] }.encoded());
    assert!(offered(reply(0), None).is_err());
    assert!(offered(reply(22), None).is_err());
    assert!(offered(reply(60001), Some("62100:62102")).is_err());
    assert!(offered(reply(62102), Some("62100:62102")).is_ok());
}
