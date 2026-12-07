//! Revalidate socket inode, account and full server birth identity before sending any Herdr payload.
use crate::{process::observed::Observed,tape::Tape,value};
use messages::api;
use std::{io,os::unix::fs::{FileTypeExt,MetadataExt},path::{Path,PathBuf}};

#[derive(Clone)]
pub(super) struct Endpoint {pub path:PathBuf,pub device:u64,pub inode:u64,pub server:api::SshProcess,pub parent:Option<u32>}
#[derive(Debug)]
struct Changed;
impl std::fmt::Display for Changed{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str("Herdr endpoint identity changed")}}
impl std::error::Error for Changed{}
fn invalid()->io::Error{io::Error::new(io::ErrorKind::PermissionDenied,Changed)}
pub(super) fn revoked(error:&io::Error)->bool{error.get_ref().is_some_and(|error|error.is::<Changed>())}
pub(super) fn socket(tape:&Tape,section:&str,path:&Path)->io::Result<(u64,u64,u32)> {
    let bytes=tape.call(section,"socket",value::bytes(path.as_os_str().as_encoded_bytes()).encoded(),||{
        let stat=std::fs::symlink_metadata(path)?;
        Ok(value::map(vec![("socket",value::boolean(stat.file_type().is_socket())),("device",value::unsigned(stat.dev())),("inode",value::unsigned(stat.ino())),("uid",value::unsigned(stat.uid().into()))]).encoded())
    })?;
    let bytes=value::read(&bytes)?;let row=value::view(&bytes);
    if row.get("socket").and_then(value::View::boolean)!=Some(true){return Err(invalid())}
    let number=|name|row.get(name).and_then(value::View::unsigned).ok_or_else(invalid);
    Ok((number("device")?,number("inode")?,number("uid")?.try_into().map_err(|_|invalid())?))
}
impl Endpoint {
    pub fn verify(tape:&Tape,section:&str,path:&Path,executable:&Path,peer:&api::SshProcess,expected:(u64,u64,u32),previous:Option<&Self>)->io::Result<Self> {
        let before=socket(tape,section,path)?;
        if before!=expected{return Err(invalid())}
        let observed=Observed::new(tape.clone(),section.into());
        let server=observed.sample(peer.pid)?;
        let arguments=observed.arguments(&server.process)?;
        let after=observed.sample(peer.pid)?;
        let named=Path::new(&server.process.executable).file_name()==Some(std::ffi::OsStr::new("herdr"))||Path::new(&server.process.executable)==executable;
        // The server is its pid, executable and start, and its account (upstream herdr process::same). Not its parent:
        // started by the client typed in a pane, it is launchd's once that client ends (a release ends it).
        if server.process!=after.process||server.uid!=after.uid||server.process!=*peer||server.uid!=before.2
            ||observed.uid()?!=server.uid
            ||!named||arguments.len()!=2||arguments[1]!="server"{return Err(invalid())}
        if socket(tape,section,path)?!=before{return Err(invalid())}
        if previous.is_some_and(|old|old.device!=before.0||old.inode!=before.1||old.server!=server.process){return Err(invalid())}
        Ok(Self{path:path.into(),device:before.0,inode:before.1,server:server.process,parent:previous.map_or(Some(server.parent),|old|old.parent)})
    }
}

#[cfg(all(test,feature="capture"))]
#[path="endpoint.test.rs"]
mod tests;
