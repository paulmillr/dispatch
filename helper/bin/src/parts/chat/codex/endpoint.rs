//! Native Codex endpoints: local sockets or numeric loopback websocket listeners only.
use crate::channel::socket::Address;
use std::{io, net::SocketAddr, path::PathBuf};
use crate::{tape::Tape,value};
use messages::api::SshProcess;

/// `launcher`: a typed launch (`<helper> launch codex`, launch.rs) whose TUI this is, with the `--remote` it passed on.
pub struct Endpoint {pub address:Address,pub host:String,pub target:String,pub launcher:Option<(u32,String)>}

/// The value of `flag` (`flag value` or `flag=value`) before any `--`.
fn argument(arguments:&[String],flag:&str)->Option<String>{
    arguments.iter().enumerate().skip(1).take_while(|(_,v)|v.as_str()!="--").find_map(|(index,arg)|{
        if arg==flag{arguments.get(index+1).cloned()}else{arg.strip_prefix(flag).and_then(|rest|rest.strip_prefix('=')).map(str::to_owned)}
    })
}
/// The typed launch that started `process` (its pid): its parent, or reached through wrappers in its process group that
/// pass the same `flag endpoint` on (npm's codex.js spawns the native binary), at most eight levels up. Any other ancestry is None.
pub(super) fn launcher(process:&SshProcess,flag:&str,endpoint:&str)->io::Result<Option<u32>>{
    let mut current=crate::process::raw(process.pid)?;
    if current.process!=*process{return Err(io::ErrorKind::NotFound.into())}
    for _ in 0..8 {
        let Ok(parent)=crate::process::raw(current.parent)else{return Ok(None)};
        let Ok(arguments)=crate::process::arguments(&parent.process)else{return Ok(None)};
        if arguments.get(1..3)==Some(&["launch".to_owned(),"codex".to_owned()]){return Ok(Some(parent.process.pid))}
        if parent.group!=current.group||argument(&arguments,flag).as_deref()!=Some(endpoint){return Ok(None)}
        current=parent;
    }
    Ok(None)
}
/// Recheck the live identities before trusting a peer whose account the Unix channel verified.
fn verify_peer(process:&SshProcess,peer:&SshProcess,identity:impl Fn(u32)->io::Result<SshProcess>,
    arguments:impl FnOnce(&SshProcess)->io::Result<Vec<String>>)->io::Result<()> {
    if identity(process.pid)?!=*process||identity(peer.pid)?!=*peer {
        return Err(io::ErrorKind::PermissionDenied.into())
    }
    if peer.pid==process.pid{return Ok(())}
    let args=arguments(peer)?;
    let server=if peer.executable==process.executable {
        args.iter().skip(1).any(|arg|arg=="app-server")
    }else{
        // Codex can use a separately installed managed App Server. Require the actual
        // native Codex image name and a direct app-server subcommand, not just an argv token.
        std::path::Path::new(&peer.executable).file_name().is_some_and(|name|name=="codex")
            &&args.get(1).is_some_and(|arg|arg=="app-server")
    };
    if !server{return Err(io::ErrorKind::PermissionDenied.into())}
    Ok(())
}
impl Endpoint {
    /// A private server: the TUI's typed launch also started the verified `peer` (upstream attach.rs Discovery::Launcher).
    /// Any other server is not identified as the launch's: its startup thread stays provisional.
    pub fn private(&self,peer:&SshProcess,tape:&Tape,section:&str)->io::Result<bool>{
        let Some((pid,remote))=&self.launcher else{return Ok(false)};
        let args=value::map(vec![("peer",value::bytes(&peer.encoded())),("launcher",value::unsigned((*pid).into())),("endpoint",value::text(remote))]).encoded();
        let bytes=tape.call(section,"server",args,||Ok(value::boolean(launcher(peer,"--listen",remote)?==Some(*pid)).encoded()))?;
        value::view(&value::read(&bytes)?).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())
    }
    pub fn verify(&self,process:&SshProcess,channel:&crate::channel::Channel,tape:&Tape,section:&str)->io::Result<Option<SshProcess>> {
        if !matches!(self.address,Address::Unix(_)){return Ok(None)}
        let peer=channel.peer()?;
        let args=value::map(vec![("process",value::bytes(&process.encoded())),("peer",value::bytes(&peer.encoded()))]).encoded();
        tape.call(section,"peer",args,||{
            verify_peer(process,&peer,crate::process::identity,crate::process::arguments)?;
            Ok(Vec::new())
        })?;Ok(Some(peer))
    }
    /// Discover only this verified process's configuration; no account-default fallback after invalid bytes.
    /// Resolve and validate both socket directories before connecting to the resulting physical path.
    pub fn discover(process:&SshProcess,transcript:Option<&std::path::Path>,tape:&Tape,section:&str,access:&std::sync::RwLock<()>)->io::Result<Self>{
        use std::os::unix::{ffi::{OsStrExt,OsStringExt},fs::{MetadataExt,FileTypeExt}};
        let args=value::map(vec![("process",value::bytes(&process.encoded())),("transcript",transcript.map_or_else(value::null,|p|value::bytes(p.as_os_str().as_bytes())))]).encoded();
        let bytes=tape.call(section,"endpoint",args,||{
            let _access=access.read().map_err(|_|io::ErrorKind::Other)?;
            if crate::process::identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}
            let arguments=crate::process::arguments(process)?;
            if arguments.iter().any(|a|a.starts_with("--remote-auth-token-env")){return Err(io::ErrorKind::PermissionDenied.into())}
            let configured=argument(&arguments,"--remote");
            let mut endpoint=if let Some(configured)=configured {Self{launcher:launcher(process,"--remote",&configured)?.map(|pid|(pid,configured.clone())),..Self::read(&configured)?}}else{
                let home=transcript.and_then(std::path::Path::to_str).and_then(|path|["/sessions/","/archived_sessions/"].into_iter()
                    .find_map(|marker|path.rsplit_once(marker).map(|(home,_)|home.to_owned())));
                let home=match home {Some(home)=>home,None=>{
                    let env=crate::process::environment(process,&["CODEX_HOME","HOME"])?;
                    match env.get("CODEX_HOME"){Some(home)=>home.clone(),None=>format!("{}/.codex",env.get("HOME").ok_or(io::ErrorKind::NotFound)?)}
                }};
                Self::read(&format!("unix://{home}/app-server-control/app-server-control.sock"))?
            };
            if let Address::Unix(path)=&mut endpoint.address {
                unsafe extern "C"{fn getuid()->u32;}
                let uid=unsafe{getuid()};
                let private=|path:&std::path::Path|->io::Result<()>{
                    let metadata=std::fs::symlink_metadata(path)?;
                    if metadata.uid()!=uid||!metadata.is_dir()||metadata.mode()&0o022!=0{return Err(io::ErrorKind::PermissionDenied.into())}Ok(())
                };
                let parent=std::fs::canonicalize(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                private(&parent)?;
                let resolved=std::fs::canonicalize(parent.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?))?;
                private(resolved.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                let metadata=std::fs::symlink_metadata(&resolved)?;
                if metadata.uid()!=uid||!metadata.file_type().is_socket(){return Err(io::ErrorKind::PermissionDenied.into())}
                *path=resolved;
            }
            if crate::process::identity(process.pid)?!=*process{return Err(io::ErrorKind::NotFound.into())}
            let (kind,address)=match endpoint.address {Address::Unix(path)=>("unix",value::bytes(path.as_os_str().as_bytes())),Address::Tcp(addr)=>("tcp",value::text(&addr.to_string()))};
            let mut fields=vec![(kind,address),("host",value::text(&endpoint.host)),("target",value::text(&endpoint.target))];
            if let Some((pid,remote))=&endpoint.launcher{fields.push(("launcher",value::map(vec![("pid",value::unsigned((*pid).into())),("endpoint",value::text(remote))])));}
            Ok(value::map(fields).encoded())
        })?;
        let result=value::read(&bytes)?;let result=value::view(&result);
        let address=if let Some(path)=result.get("unix").and_then(value::View::bytes){Address::Unix(PathBuf::from(std::ffi::OsString::from_vec(path.into())))}else{
            Address::Tcp(result.get("tcp").and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?.parse().map_err(|_|io::ErrorKind::InvalidData)?)
        };
        // Only a typed launch's TUI records its launcher.
        let launcher=result.get("launcher").map(|launcher|->io::Result<_>{Ok((launcher.get("pid").and_then(value::View::unsigned).and_then(|pid|u32::try_from(pid).ok()).ok_or(io::ErrorKind::InvalidData)?,
            launcher.get("endpoint").and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?.to_owned()))}).transpose()?;
        Ok(Self {address,host:result.get("host").and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?.into(),target:result.get("target").and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?.into(),launcher})
    }
    pub fn read(value:&str)->io::Result<Self>{
        let invalid=||io::Error::new(io::ErrorKind::InvalidData,"Invalid Codex endpoint");
        if let Some(path)=value.strip_prefix("unix://") {
            if !path.starts_with('/')||path.as_bytes().contains(&0){return Err(invalid())}
            return Ok(Self {address:Address::Unix(PathBuf::from(path)),host:"localhost".into(),target:"/".into(),launcher:None})
        }
        let value=value.strip_prefix("ws://").ok_or_else(invalid)?;
        if value.contains(['@','#'])||value.chars().any(char::is_control){return Err(invalid())}
        let split=value.find(['/','?']).unwrap_or(value.len());
        let authority=&value[..split];
        let address=authority.strip_prefix("localhost:").map_or_else(||authority.to_owned(),|port|format!("127.0.0.1:{port}"));
        let address:SocketAddr=address.parse().map_err(|_|invalid())?;
        if !address.ip().is_loopback(){return Err(invalid())}
        let target=match &value[split..] {""=>"/".into(),value if value.starts_with('?')=>format!("/{value}"),value=>value.into()};
        Ok(Self {address:Address::Tcp(address),host:authority.into(),target,launcher:None})
    }
}
#[cfg(test)]
#[path="endpoint.test.rs"]
mod tests;

#[cfg(test)]
#[path="endpoint.peer.test.rs"]
mod peer_tests;
