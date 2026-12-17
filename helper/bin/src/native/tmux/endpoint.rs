//! The original controller's same-server binding: socket identity, native birth tuple and authenticated peer.
use crate::{tape::Tape,value,process::observed::Observed};
use messages::api::SshProcess;
use std::{io,os::unix::fs::{MetadataExt,FileTypeExt},path::Path};

#[derive(Clone)]
pub(super) struct Endpoint {pub path:String,pub server:SshProcess,pub uid:u32,identity:Vec<u64>}
impl Endpoint {
    /// The tmux to speak to this server with: the server's own executable, as its identity recorded it. A client of
    /// another tmux version cannot talk to it ("server exited unexpectedly"), and the search path's tmux need not be the
    /// one that started it (a login PATH's pinned tmux beside the system's). Else, when that executable was replaced
    /// since (Linux names it "... (deleted)") or is unknown, the one found on the search path.
    pub fn program<'a>(&'a self,found:Option<&'a str>)->Option<&'a str>{
        let own=self.server.executable.as_str();
        if own.starts_with('/')&&!own.ends_with(" (deleted)"){Some(own)}else{found}
    }
    pub fn identity(&self)->String{format!("server:{}:{}:{}:{}:{}:{}",self.uid,self.server.pid,self.server.seconds,self.server.microseconds,self.identity[4],self.identity[5])}
    pub fn key(&self,namespace:&str)->String{
        let record=value::map(vec![("namespace",value::text(namespace)),("path",value::text(&self.path)),("server",value::bytes(&self.server.encoded())),("uid",value::unsigned(self.uid.into())),("identity",value::list(self.identity.iter().copied().map(value::unsigned).collect()))]);
        use std::fmt::Write;let mut key=String::from("tmux/");for byte in record.encoded(){write!(key,"{byte:02x}").expect("String write");}key
    }
    pub fn parse(key:&str)->io::Result<(String,Self)>{
        let key=key.strip_prefix("tmux/").ok_or(io::ErrorKind::InvalidInput)?;
        if key.len()%2!=0{return Err(io::ErrorKind::InvalidInput.into())}
        let bytes=key.as_bytes().chunks_exact(2).map(|pair|std::str::from_utf8(pair).ok().and_then(|pair|u8::from_str_radix(pair,16).ok()).ok_or_else(||io::Error::from(io::ErrorKind::InvalidInput))).collect::<io::Result<Vec<_>>>()?;
        let owned=value::read(&bytes)?;let row=value::view(&owned);
        let namespace=row.get("namespace").and_then(value::View::string).filter(|s|!s.is_empty()).ok_or(io::ErrorKind::InvalidData)?.to_owned();
        let path=row.get("path").and_then(value::View::string).filter(|p|Path::new(p).is_absolute()&&!p.bytes().any(|b|b<32||b==127)).ok_or(io::ErrorKind::InvalidData)?.to_owned();
        let server=row.get("server").and_then(value::View::bytes).and_then(SshProcess::decode).ok_or(io::ErrorKind::InvalidData)?;
        let uid=row.get("uid").and_then(value::View::unsigned).and_then(|n|u32::try_from(n).ok()).ok_or(io::ErrorKind::InvalidData)?;
        let identity=row.get("identity").and_then(value::View::array).ok_or(io::ErrorKind::InvalidData)?.map(|n|n.unsigned().ok_or_else(||io::Error::from(io::ErrorKind::InvalidData))).collect::<io::Result<Vec<_>>>()?;
        if identity.len()!=6{return Err(io::ErrorKind::InvalidData.into())}
        Ok((namespace,Self{path,server,uid,identity}))
    }
    fn metadata(tape:&Tape,section:&str,path:&str)->io::Result<Vec<u64>>{
        let bytes=tape.call(section,"endpoint",value::text(path).encoded(),||{
            let path=Path::new(path);let parent=std::fs::metadata(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let socket=std::fs::symlink_metadata(path)?;
            Ok(value::list(vec![value::boolean(parent.is_dir()),value::boolean(socket.file_type().is_socket()),value::unsigned(parent.uid().into()),value::unsigned(socket.uid().into()),value::unsigned(parent.dev()),value::unsigned(parent.ino()),value::unsigned(socket.dev()),value::unsigned(socket.ino())]).encoded())
        })?;
        let owned=value::read(&bytes)?;let rows=value::view(&owned).array().ok_or(io::ErrorKind::InvalidData)?.collect::<Vec<_>>();
        if rows.len()!=8||rows[0].boolean()!=Some(true)||rows[1].boolean()!=Some(true){return Err(io::ErrorKind::PermissionDenied.into())}
        rows[2..].iter().map(|v|v.unsigned().ok_or_else(||io::ErrorKind::InvalidData.into())).collect()
    }
    pub fn bind(tape:&Tape,section:&str,path:String,pid:u32)->io::Result<Self>{
        if !Path::new(&path).is_absolute()||path.bytes().any(|b|b<32||b==127){return Err(io::ErrorKind::InvalidInput.into())}
        let observed=Observed::new(tape.clone(),section.into());let uid=observed.uid()?;let before=observed.sample(pid)?;
        let identity=Self::metadata(tape,section,&path)?;
        if before.uid!=uid||identity[1]!=u64::from(uid)||Path::new(&before.process.executable).file_name()!=Some(std::ffi::OsStr::new("tmux"))||observed.sample(pid)?!=before{return Err(io::ErrorKind::PermissionDenied.into())}
        Ok(Self{path,server:before.process,uid,identity})
    }
    /// The original server process no longer exists (a reused PID is not that server).
    pub fn gone(&self,tape:&Tape,section:&str)->io::Result<bool>{
        match Observed::new(tape.clone(),section.into()).sample(self.server.pid){
            Ok(server)=>Ok(server.process!=self.server||server.uid!=self.uid),
            Err(error) if error.kind()==io::ErrorKind::NotFound=>Ok(true),
            Err(error)=>Err(error),
        }
    }
    pub fn validate(&self,tape:&Tape,section:&str)->io::Result<()>{
        let observed=Observed::new(tape.clone(),section.into());let before=observed.sample(self.server.pid)?;
        if before.uid!=self.uid||before.process!=self.server||Self::metadata(tape,section,&self.path)?!=self.identity||observed.sample(self.server.pid)?!=before{return Err(io::ErrorKind::NotFound.into())}
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn a_known_server_is_spoken_to_with_its_own_tmux() {
    let endpoint=|executable:&str|Endpoint{path:"/s".into(),server:SshProcess{pid:7,executable:executable.into(),..Default::default()},uid:1,identity:vec![0;6]};
    // A login PATH's pinned tmux started the server; the search path's is the system's, of another protocol version.
    assert_eq!(endpoint("/home/u/.local/opt/tmux-3.8/tmux").program(Some("/usr/bin/tmux")),Some("/home/u/.local/opt/tmux-3.8/tmux"));
    assert_eq!(endpoint("/opt/tmux (deleted)").program(Some("/usr/bin/tmux")),Some("/usr/bin/tmux"),"replaced since: the one found");
    assert_eq!(endpoint("/opt/tmux (deleted)").program(None),None);
    assert_eq!(endpoint("").program(Some("/usr/bin/tmux")),Some("/usr/bin/tmux"),"unknown: the one found");
}
