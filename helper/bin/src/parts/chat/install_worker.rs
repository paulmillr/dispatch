//! Physical installation jobs. The caller captures the whole result on its own Tape section.
use super::harness;
use messages::api;
use crate::value::{self, View};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::{fs, io::{self, Read}, os::unix::{fs::{MetadataExt, OpenOptionsExt}}, path::PathBuf,
    sync::{Arc, atomic::{AtomicBool, Ordering}}};
use super::super::write::{self, Expected, Guard};

pub(super) struct File {
    pub path: PathBuf,
    pub bytes: Option<Vec<u8>>,
    pub expected: Expected,
    pub mode: u32,
}

pub(super) fn guard(m: &fs::Metadata) -> io::Result<Guard> {
    let ns = |seconds: i64, nanos: i64| seconds.checked_mul(1_000_000_000).and_then(|n| n.checked_add(nanos)).ok_or(io::ErrorKind::InvalidData);
    Ok(Guard { kind: Some(if m.is_file(){api::FilesKind::FILE}else if m.is_dir(){api::FilesKind::DIRECTORY}else if m.file_type().is_symlink(){api::FilesKind::SYMLINK}else{api::FilesKind::OTHER}), size: Some(m.size()), device: Some(m.dev()), inode: Some(m.ino()),
        modified_ns: Some(ns(m.mtime(), m.mtime_nsec())?), changed_ns: Some(ns(m.ctime(), m.ctime_nsec())?) })
}

/// O_NOFOLLOW | O_NONBLOCK: a link or a FIFO in an agent's folder is never what Dispatch reads or changes.
const FLAGS: i32 = if cfg!(target_vendor="apple") { 0x100 | 4 } else if cfg!(target_arch="aarch64") { 0x8000 | 0x800 } else { 0x20000 | 0x800 };

/// `loose`: a file group or others can write is read too (Pi's extension and receipt, which `repair` then fixes).
pub(super) fn read(path: PathBuf, loose: bool) -> io::Result<File> {
    let mut file = match fs::File::options().read(true).custom_flags(FLAGS).open(&path) {
        Ok(file) => file,
        Err(e) if e.kind()==io::ErrorKind::NotFound => return Ok(File { path, bytes:None, expected:Expected::Absent, mode:0o600 }),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    unsafe extern "C" { fn getuid() -> u32; }
    if !before.is_file() || before.nlink()!=1 || before.uid()!=unsafe { getuid() } || !loose && before.mode() & 0o022 != 0 || before.size()>1_048_576 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Agent settings ownership or mode is unsafe"));
    }
    let expected = guard(&before)?;
    let mut bytes=Vec::new();
    Read::by_ref(&mut file).take(1_048_577).read_to_end(&mut bytes)?;
    let after=file.metadata()?;
    if guard(&after)?!=expected || (before.mode(),before.uid(),before.gid())!=(after.mode(),after.uid(),after.gid()) || bytes.len() as u64!=before.size() {
        return Err(io::Error::new(io::ErrorKind::InvalidData,"Agent settings changed during setup"));
    }
    Ok(File {path,bytes:Some(bytes),expected:Expected::Same(expected),mode:before.mode()})
}

pub(super) struct Effects {
    pub tape:crate::tape::Tape,
    pub section:String,
    pub cancelled:Arc<AtomicBool>,
    pub uid:u32,
}
impl Effects {
    pub fn check(&self)->io::Result<()> {
        let bytes=self.tape.call(&self.section,"cancelled",Vec::new(),||Ok(value::boolean(self.cancelled.load(Ordering::Acquire)).encoded()))?;
        let v=value::read(&bytes)?;
        match value::view(&v).boolean().ok_or(io::ErrorKind::InvalidData)? {true=>Err(io::ErrorKind::Interrupted.into()),false=>Ok(())}
    }
    pub fn read(&self,path:PathBuf,loose:bool)->io::Result<File> {
        let bytes=self.tape.call(&self.section,"read",value::bytes(path.as_os_str().as_bytes()).encoded(),|| {
            let f=read(path.clone(),loose)?;
            let expected=match f.expected {Expected::Absent=>value::null(),Expected::Same(g)=>value::bytes(&revision(g)?.encoded()),Expected::Any=>return Err(io::ErrorKind::InvalidData.into())};
            Ok(value::map(vec![("bytes",f.bytes.as_ref().map_or_else(value::null,|b|value::bytes(b))),
                ("mode",value::unsigned(f.mode.into())),("revision",expected)]).encoded())
        })?;
        let v=value::read(&bytes)?;let v=value::view(&v);
        let bytes=v.get("bytes").and_then(View::bytes).map(|b|b.to_vec());
        let expected=match v.get("revision").and_then(View::bytes) {
            Some(bytes)=>Expected::Same(Guard::from(api::FilesRevision::decode(bytes).ok_or(io::ErrorKind::InvalidData)?)),
            None if bytes.is_none()=>Expected::Absent,None=>return Err(io::ErrorKind::InvalidData.into()),
        };
        Ok(File{path,bytes,expected,mode:v.get("mode").and_then(View::unsigned).and_then(|m|m.try_into().ok()).ok_or(io::ErrorKind::InvalidData)?})
    }
    pub fn stat(&self,path:&std::path::Path)->io::Result<Option<(Guard,u32)>> {
        let bytes=self.tape.call(&self.section,"stat",value::bytes(path.as_os_str().as_bytes()).encoded(),|| {
            match fs::symlink_metadata(path) {
                Ok(m)=>Ok(value::map(vec![("revision",value::bytes(&revision(guard(&m)?)?.encoded())),("uid",value::unsigned(m.uid().into()))]).encoded()),
                Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(value::null().encoded()),Err(e)=>Err(e),
            }
        })?;
        let v=value::read(&bytes)?;let v=value::view(&v);
        let Some(revision)=v.get("revision").and_then(View::bytes) else {return Ok(None)};
        let g=Guard::from(api::FilesRevision::decode(revision).ok_or(io::ErrorKind::InvalidData)?);
        Ok(Some((g,v.get("uid").and_then(View::unsigned).and_then(|u|u.try_into().ok()).ok_or(io::ErrorKind::InvalidData)?)))
    }
    /// Kind (`directory`, `symlink`, `file`, `other`), owner and mode of `path` itself; None when it doesn't exist.
    pub fn lstat(&self,path:&std::path::Path)->io::Result<Option<(String,u64,u64)>> {
        let bytes=self.tape.call(&self.section,"lstat",value::bytes(path.as_os_str().as_bytes()).encoded(),|| match fs::symlink_metadata(path) {
            Ok(m)=>{
                let kind=if m.is_dir(){"directory"}else if m.file_type().is_symlink(){"symlink"}else if m.is_file(){"file"}else{"other"};
                Ok(value::map(vec![("kind",value::text(kind)),("uid",value::unsigned(m.uid().into())),("mode",value::unsigned(m.mode().into()))]).encoded())
            }
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(value::null().encoded()),Err(e)=>Err(e),
        })?;
        let v=value::read(&bytes)?;let v=value::view(&v);
        let Some(kind)=v.get("kind").and_then(View::string) else {return Ok(None)};
        let number=|name|v.get(name).and_then(View::unsigned).ok_or(io::ErrorKind::InvalidData);
        Ok(Some((kind.to_owned(),number("uid")?,number("mode")?)))
    }
    /// Where `path` leads, links resolved; None when it doesn't exist.
    pub fn realpath(&self,path:&std::path::Path)->io::Result<Option<PathBuf>> {
        let bytes=self.tape.call(&self.section,"realpath",value::bytes(path.as_os_str().as_bytes()).encoded(),|| match fs::canonicalize(path) {
            Ok(real)=>Ok(value::bytes(real.as_os_str().as_bytes()).encoded()),
            Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(value::null().encoded()),Err(e)=>Err(e),
        })?;
        let v=value::read(&bytes)?;
        Ok(value::view(&v).bytes().map(|b|PathBuf::from(std::ffi::OsString::from_vec(b.to_vec()))))
    }
    /// Takes group and others' write (and everyone's execute) from a file read as `file`, the same file still
    /// (device and inode), then reads it again: the write that may follow pins it as it is now.
    pub fn repair(&self,file:&File)->io::Result<File> {
        let Expected::Same(guard)=file.expected else {return Err(io::ErrorKind::InvalidData.into())};
        let mode=file.mode&0o644;
        let args=value::map(vec![("path",value::bytes(file.path.as_os_str().as_bytes())),("mode",value::unsigned(mode.into()))]).encoded();
        self.effect("mode",args,||{
            use std::os::unix::fs::PermissionsExt;
            let opened=fs::File::options().read(true).custom_flags(FLAGS).open(&file.path)?;
            let now=opened.metadata()?;
            if (Some(now.dev()),Some(now.ino()))!=(guard.device,guard.inode) {return Err(io::Error::new(io::ErrorKind::InvalidData,"Agent settings changed during setup"))}
            opened.set_permissions(fs::Permissions::from_mode(mode))
        })?;
        self.read(file.path.clone(),true)
    }
    /// Pi's extension, as an install writes it, kept with the recording: an edit to `pi.js` changes no older recording.
    /// One from before that holds no script and was made with `pi.recorded.js` (delete that once none is left).
    pub fn script(&self)->io::Result<Vec<u8>> {
        let section=format!("{}/script",self.section);
        #[cfg(feature="capture")]
        if self.tape.replaying()&&!self.tape.holds(&section) {return Ok(include_bytes!("pi.recorded.js").to_vec())}
        let bytes=self.tape.call(&section,"read",Vec::new(),||Ok(value::bytes(super::super::pi::SCRIPT).encoded()))?;
        let v=value::read(&bytes)?;
        Ok(value::view(&v).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec())
    }
    pub fn effect(&self,op:&str,args:Vec<u8>,run:impl FnOnce()->io::Result<()>)->io::Result<()> {
        self.tape.call(&self.section,op,args,||{run()?;Ok(Vec::new())})?;Ok(())
    }
}
fn revision(g:Guard)->io::Result<api::FilesRevision> {
    Ok(api::FilesRevision{kind:g.kind.ok_or(io::ErrorKind::InvalidData)?,size:g.size.ok_or(io::ErrorKind::InvalidData)?,
        device:g.device.ok_or(io::ErrorKind::InvalidData)?,inode:g.inode.ok_or(io::ErrorKind::InvalidData)?,
        modified_ns:g.modified_ns.ok_or(io::ErrorKind::InvalidData)?,changed_ns:g.changed_ns.ok_or(io::ErrorKind::InvalidData)?})
}

/// The command an agent's hooks run: this helper's stable executable, `hook <harness>` (also a Claude limits read's
/// status line, so nothing new is trusted).
pub(crate) fn hook_command(tape:&crate::tape::Tape,section:&str,storage:&std::path::Path,harness:&str)->io::Result<String> {
    let base=storage.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let executable=tape.call(section,"executable",value::bytes(base.as_os_str().as_bytes()).encoded(),||
        Ok(value::bytes(crate::executable::stable(base)?.as_os_str().as_bytes()).encoded()))?;
    let executable=value::read(&executable)?;
    let executable=PathBuf::from(std::ffi::OsString::from_vec(value::view(&executable).bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec()));
    Ok(format!("'{}' hook {}",executable.to_str().ok_or(io::ErrorKind::InvalidData)?.replace('\'',"'\\''"),harness))
}

/// Why agent hooks are not turned on on a host whose helper runs from the runtime folder (0.1.9
/// Dispatch/SSH/SSHBootstrap.swift:71 `hooksUnavailable`, thrown by Dispatch/Chat/HelperChat.swift:273).
const HOOKS_UNAVAILABLE:&str="Agent hooks are unavailable on this host: they run ~/.dispatch/bin/dispatch-helper, and its home folder cannot run programs.";
/// Whether this helper runs from the runtime folder's cache (`$XDG_RUNTIME_DIR/dispatch/bin/versions/<digest>/dispatch-helper`,
/// bootstrap.rs Root::Runtime), as on a host whose home folder cannot run programs (0.1.9 SSHCoordinator.swift:273
/// `helperOutsideHome`).
fn outside_home()->bool {
    let Some(runtime)=std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path|path.is_absolute()) else {return false};
    match (fs::canonicalize(runtime.join("dispatch/bin/versions")),std::env::current_exe().and_then(fs::canonicalize)) {
        (Ok(cache),Ok(image))=>image.starts_with(cache),
        _=>false,
    }
}

pub(super) fn run(home:PathBuf, storage:PathBuf, remote:bool, params:api::ChatSetupParams,
    binding:Option<api::SshProcess>, cancelled:Arc<AtomicBool>, tape:crate::tape::Tape, section:String) -> io::Result<api::ChatSetup> {
    let mut effects=Effects{tape,section,cancelled,uid:0};
    effects.check()?;
    // Grok needs nothing installed: its own list of open conversations, its transcript and its screen say all Chat shows,
    // and a hook of it cannot approve. None of its files is changed.
    if params.harness=="grok" {return Ok(api::ChatSetup{installed:true,..Default::default()})}
    let scope=effects.tape.call(&effects.section,"environment",binding.as_ref().map_or_else(||value::null().encoded(),|b|value::bytes(&b.encoded()).encoded()),|| {
        if remote&&params.enabled==Some(true)&&outside_home() {return Err(io::Error::other(HOOKS_UNAVAILABLE))}
        let process=binding.clone().map(Ok).unwrap_or_else(||crate::process::identity(std::process::id()))?;
        let environment=crate::process::environment(&process,&["HOME","CLAUDE_CONFIG_DIR","CODEX_HOME","PI_CODING_AGENT_DIR"])?;
        unsafe extern "C" {fn getuid()->u32;}
        Ok(value::map(vec![("process",value::bytes(&process.encoded())),("uid",value::unsigned(unsafe{getuid()}.into())),
            ("environment",value::map(environment.iter().map(|(k,v)|(k.as_str(),value::text(v))).collect()))]).encoded())
    })?;
    let scope=value::read(&scope)?;let scope=value::view(&scope);
    let process=api::SshProcess::decode(scope.get("process").and_then(View::bytes).ok_or(io::ErrorKind::InvalidData)?).ok_or(io::ErrorKind::InvalidData)?;
    effects.uid=scope.get("uid").and_then(View::unsigned).and_then(|u|u.try_into().ok()).ok_or(io::ErrorKind::InvalidData)?;
    let environment=scope.get("environment").ok_or(io::ErrorKind::InvalidData)?;
    let variable=|name|environment.get(name).and_then(View::string).filter(|v|!v.is_empty()).map(PathBuf::from);
    // A test's helper takes no account's home from an environment (its own, the app's under XCTest, is the account's).
    let base=variable("HOME").filter(|home|crate::process::test_root().is_none()||!crate::process::holds_account(home)).unwrap_or(home);
    let (name,default)=match params.harness.as_str() {
        "agy"=>("", ".gemini/config"), "claude"=>("CLAUDE_CONFIG_DIR", ".claude"), "codex"=>("CODEX_HOME", ".codex"), "pi"=>("PI_CODING_AGENT_DIR", ".pi/agent"),
        _=>return Err(io::ErrorKind::InvalidInput.into()),
    };
    let directory=(!name.is_empty()).then(||variable(name)).flatten().unwrap_or_else(||base.join(default));
    let directory=match directory.strip_prefix("~"){Ok(path)=>base.join(path),Err(_)=>directory};
    if !directory.is_absolute(){return Err(io::ErrorKind::InvalidInput.into())}
    crate::process::contained(&directory)?;
    let command=hook_command(&effects.tape,&effects.section,&storage,&params.harness)?;
    let (files,mut result)=harness::plan(&effects,&directory,&command,&params,remote)?;
    if params.enabled.is_some() {
        let mut published=false;
        for (file,edit) in files.iter().zip(&result.edits) {
            if edit.before==edit.after{continue}
            effects.check()?;
            let actual=effects.tape.call(&effects.section,"identity",value::bytes(&process.encoded()).encoded(),||Ok(value::bytes(&crate::process::identity(process.pid)?.encoded()).encoded()))?;
            let actual=value::read(&actual)?;
            if api::SshProcess::decode(value::view(&actual).bytes().ok_or(io::ErrorKind::InvalidData)?)!=Some(process.clone()){return Err(io::ErrorKind::NotFound.into())}
            let args=value::map(vec![("path",value::bytes(file.path.as_os_str().as_bytes())),
                ("before",file.bytes.as_ref().map_or_else(value::null,|b|value::bytes(b))),
                ("after",edit.after.as_ref().map_or_else(value::null,|b|value::bytes(b)))]).encoded();
            effects.check()?;
            // A test's helper never writes an agent's settings outside its test folders (process::contained).
            let outcome=effects.effect("publish",args,||crate::process::contained(&file.path).and_then(|()|match &edit.after {
                Some(bytes)=>{
                    fs::DirBuilder::new().recursive(true).mode(0o700).create(file.path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
                    write::write(&file.path,bytes,0o600,file.expected,None,file.bytes.as_deref())
                }
                None if file.bytes.is_some()=>write::remove(&file.path,file.expected,file.bytes.as_deref()),None=>Ok(()),
            }));
            if let Err(error)=outcome{return Err(if published{io::Error::other(format!("Installation partly changed before failure: {error}"))}else{error})}
            published=true;
        }
        if params.enabled==Some(true){result.installed=true;}
        if params.enabled==Some(false)&&(params.harness=="pi"||params.harness=="claude"&&!remote){result.installed=false;}
    }
    Ok(result)
}
use std::os::unix::fs::DirBuilderExt;

#[cfg(test)]
#[path="install_worker.test.rs"]
mod tests;
