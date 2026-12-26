//! Guarded publication and transfer ownership, using the retained pinned-descriptor archive engine.
use super::*;
use std::time::{Duration,Instant};

fn plain(path:&Path)->io::Result<()> {
    absolute(path)?;
    let bytes=path.as_os_str().as_bytes();
    if bytes.contains(&0) || (bytes!=b"/" && bytes[1..].split(|b|*b==b'/').any(|p|matches!(p,b""|b"."|b".."))) {return Err(io::ErrorKind::InvalidInput.into())}
    Ok(())
}
fn identity(metadata:&fs::Metadata)->api::FilesIdentity {api::FilesIdentity {device:metadata.dev(),inode:metadata.ino()}}
fn write(p:api::FilesWriteParams)->io::Result<api::FilesRevision> {
    let path=path(p.path)?;plain(&path)?;
    if p.bytes.len()>8<<20 {return Err(io::ErrorKind::QuotaExceeded.into())}
    if p.mode.is_some_and(|m|m>0o7777) || p.replace!=p.replaced.is_some() {return Err(io::ErrorKind::InvalidInput.into())}
    let parent=fs::canonicalize(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let folder=unix::directory(&parent,true)?;
    if identity(&folder.metadata()?)!=p.parent {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
    let name=path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let original=if let Some(expected)=&p.replaced {
        let file=unix::open(&folder,name,None)?;let m=file.metadata()?;
        if !m.is_file() || identity(&m)!=*expected {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
        Some(revision(m)?)
    } else {if unix::exists(&folder,name)? {return Err(io::ErrorKind::AlreadyExists.into())}None};
    let temporary=std::ffi::OsString::from(format!(".dispatch-{}.tmp",nonce()?));
    let mut created=false;let mut stranded=false;
    let result=(|| {
        let mut file=unix::open(&folder,&temporary,Some(p.mode.unwrap_or(0o644)&0o777))?;created=true;
        file.write_all(&p.bytes)?;file.sync_all()?;
        if let Some(expected)=original {
            swap(&folder,&temporary,name,&expected,&mut stranded)?;
        } else {unix::publish(&folder,&temporary,name,false)?;}
        folder.sync_all()?;revision(file.metadata()?)
    })();
    if result.is_err() && created && !stranded {let _=unix::remove(&folder,&temporary);}
    result
}
/// Puts `temporary` in `name`'s place if `name` is still `expected`, checked again on what came out, and removes the
/// original. `stranded`: the original is left under the temporary name, because it could not be put back.
fn swap(folder:&fs::File,temporary:&std::ffi::OsStr,name:&std::ffi::OsStr,expected:&api::FilesRevision,stranded:&mut bool)->io::Result<()> {
    if revision(unix::open(folder,name,None)?.metadata()?)?!=*expected {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
    unix::exchange(folder,temporary,name)?;
    let actual=revision(unix::open(folder,temporary,None)?.metadata()?)?;
    if (api::FilesRevision {changed_ns:expected.changed_ns,..actual})!=*expected {
        if let Err(e)=unix::exchange(folder,temporary,name) {*stranded=true;return Err(io::Error::other(format!("checked write could not restore original at {}: {e}",temporary.to_string_lossy())))}
        return Err(io::ErrorKind::StaleNetworkFileHandle.into())
    }
    unix::remove(folder,temporary)
}

/// files.save. The new contents replace the file in one step, as `write` does, when a new file can be all the old one was;
/// else (another hard link, another owner, attributes it cannot have, a folder or file system that refuses the swap) they
/// are written into the file itself, which keeps those and is not atomic: a write that fails puts the old bytes back.
fn save(p:api::FilesSaveParams)->io::Result<api::FilesRevision> {
    let path=path(p.path)?;plain(&path)?;
    if p.bytes.len()>8<<20 {return Err(io::ErrorKind::QuotaExceeded.into())}
    let Some(expected)=p.expected else {return create(&path,&p.bytes)};
    // The link's target, so the link stays a link.
    let target=fs::canonicalize(&path)?;
    let folder=unix::directory(target.parent().ok_or(io::ErrorKind::InvalidInput)?,true)?;
    let name=target.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let original=unix::open(&folder,name,None)?;
    let before=original.metadata()?;
    if !before.is_file() || revision(before.clone())?!=expected {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
    // Replacing needs only the folder's permission: a file made read-only stays so.
    let writable=unix::writable(&folder,name)?;
    match replace(&folder,name,&original,&before,&p.bytes,&expected) {
        Ok(Some(saved))=>Ok(saved),
        Ok(None)=>overwrite(&original,&writable,&p.bytes,&expected),
        Err(e)=>Err(e),
    }
}

fn create(path:&Path,bytes:&[u8])->io::Result<api::FilesRevision> {
    let parent=fs::canonicalize(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let folder=unix::directory(&parent,true)?;
    let name=path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    if unix::exists(&folder,name)? {return Err(io::ErrorKind::AlreadyExists.into())}
    let temporary=std::ffi::OsString::from(format!(".dispatch-{}.tmp",nonce()?));
    // As any program makes a file: 0666 less the account's umask.
    let mut file=unix::open(&folder,&temporary,Some(0o666))?;
    let result=(|| {
        file.write_all(bytes)?;file.sync_all()?;
        unix::publish(&folder,&temporary,name,false)?;
        folder.sync_all()?;revision(file.metadata()?)
    })();
    if result.is_err() {let _=unix::remove(&folder,&temporary);}
    result
}

/// None: a new file cannot stand in for this one; nothing has changed.
fn replace(folder:&fs::File,name:&std::ffi::OsStr,original:&fs::File,before:&fs::Metadata,bytes:&[u8],expected:&api::FilesRevision)->io::Result<Option<api::FilesRevision>> {
    use std::os::unix::fs::{PermissionsExt,fchown};
    if before.nlink()>1 {return Ok(None)}
    let temporary=std::ffi::OsString::from(format!(".dispatch-{}.tmp",nonce()?));
    // Private until it has the original's mode: its contents may be secrets.
    let mut file=match unix::open(folder,&temporary,Some(0o600)) {
        Ok(file)=>file,
        Err(e) if matches!(e.kind(),io::ErrorKind::PermissionDenied|io::ErrorKind::ReadOnlyFilesystem)=>return Ok(None),
        Err(e)=>return Err(e),
    };
    let mut stranded=false;
    let result=(|| {
        let made=file.metadata()?;
        if made.uid()!=before.uid() || (made.gid()!=before.gid() && fchown(&file,None,Some(before.gid())).is_err()) || !unix::carry(original,&file) {return Ok(None)}
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(before.mode()&0o777))?;
        file.sync_all()?;
        match swap(folder,&temporary,name,expected,&mut stranded) {
            Ok(())=>{},
            Err(e) if e.kind()==io::ErrorKind::Unsupported=>return Ok(None),
            Err(e)=>return Err(e),
        }
        folder.sync_all()?;Ok(Some(revision(file.metadata()?)?))
    })();
    if !stranded && !matches!(result,Ok(Some(_))) {let _=unix::remove(folder,&temporary);}
    result
}

fn overwrite(original:&fs::File,file:&fs::File,bytes:&[u8],expected:&api::FilesRevision)->io::Result<api::FilesRevision> {
    use std::os::unix::fs::FileExt;
    let mut old=vec![0;usize::try_from(expected.size).map_err(|_|io::ErrorKind::QuotaExceeded)?];
    original.read_exact_at(&mut old,0)?;
    if revision(file.metadata()?)?!=*expected {return Err(io::ErrorKind::StaleNetworkFileHandle.into())}
    let put=|bytes:&[u8]|->io::Result<()> {file.write_all_at(bytes,0)?;file.set_len(bytes.len() as u64)?;file.sync_all()};
    if let Err(e)=put(bytes) {
        return Err(match put(&old) {Ok(())=>e,Err(back)=>io::Error::other(format!("{e}; the old contents could not be put back: {back}"))})
    }
    revision(file.metadata()?)
}
fn summary(p:api::FilesSummaryParams)->io::Result<api::FilesSummary> {
    let path=path(p.path)?;let path=path.as_path();let limit=if p.limit==0 {100_000}else{p.limit.min(1_000_000)};let deadline=Instant::now()+Duration::from_secs(5);
    let mut totals = api::FilesSummary::default();
    let mut visited = 0u64;
    let mut folders = Vec::new();
    let mut listing = Some(std::fs::read_dir(path)?);
    loop {
        let Some(entries) = listing.take() else {
            let Some(folder) = folders.pop() else {
                return Ok(totals);
            };
            listing = std::fs::read_dir(folder).ok();
            // A folder below that cannot be read (its permissions, or a Mac refusing a place it guards) is left out and
            // the totals are `truncated`, so they read as "at least", never as the whole (upstream 0.1.10 listing.rs walk).
            if listing.is_none() {
                totals.truncated = true;
            }
            continue;
        };
        // An entry that fails to read ends this directory, not the walk, and leaves the totals short.
        for entry in entries {
            let Ok(entry) = entry else {
                totals.truncated = true;
                break;
            };
            if visited == limit || Instant::now() >= deadline {
                totals.truncated = true;
                return Ok(totals);
            }
            visited += 1;
            // DirEntry's type and metadata never follow a symlink.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                totals.folders += 1;
                folders.push(entry.path());
            } else {
                totals.files += 1;
                if kind.is_file() {
                    let size = entry.metadata().map_or(0, |value| value.len());
                    totals.bytes = totals.bytes.saturating_add(size);
                }
            }
        }
    }
}

impl Transfers {
    pub fn call(&mut self,command:api::command::Files,stop:&Stop,budget:u64)->io::Result<Vec<u8>> {
        use api::command::Files as F;
        Ok(match command {
            F::Summary(p)=>encoded::<commands::FilesSummary>(summary(p)?),
            F::Write(p)=>encoded::<commands::FilesWrite>(write(p)?),
            F::Save(p)=>encoded::<commands::FilesSave>(save(p)?),
            F::Mkdir(p)=>{let path=path(p.path)?;plain(&path)?;if path.parent().is_none(){return Err(io::ErrorKind::InvalidInput.into())}fs::create_dir_all(path)?;Vec::new()}
            F::Move(p)=>{let from=path(p.from)?;let to=path(p.to)?;plain(&from)?;plain(&to)?;
                let (Some(source),Some(name),Some(target),Some(renamed))=(from.parent(),from.file_name(),to.parent(),to.file_name()) else {return Err(io::ErrorKind::InvalidInput.into())};
                match unix::rename(&unix::directory(source,false)?,name,&unix::directory(target,false)?,renamed) {Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::CrossesDevices=>archive::moved(&from,&to,stop)?,Err(e)=>return Err(e)}Vec::new()}
            F::Remove(p)=>{let path=path(p.path)?;plain(&path)?;archive::remove_tree(&path)?;Vec::new()}
            F::Pack(p)=>{
                if p.transfer.is_empty() || p.paths.is_empty() || self.packs.contains_key(&p.transfer) {return Err(io::ErrorKind::InvalidInput.into())}
                if !self.swept {archive::sweep("dispatch-pack-",Duration::from_secs(24*60*60))?;self.swept=true;}
                let base=path(p.base)?;let paths=p.paths.into_iter().map(path).collect::<io::Result<Vec<_>>>()?;
                let archive=std::env::temp_dir().join(format!("dispatch-pack-{}.tar.zst",nonce()?));
                let result=archive::pack(&base,&paths,&archive,if p.limit==0 {250_000}else{p.limit.min(1_000_000)},budget,stop)?;
                self.packs.insert(p.transfer,archive);encoded::<commands::FilesPack>(result)
            }
            F::PackDrop(p)=>{if let Some(path)=self.packs.get(&p.transfer) {match archive::remove_tree(path){Ok(())=>{},Err(e) if e.kind()==io::ErrorKind::NotFound=>{},Err(e)=>return Err(e)}}self.packs.remove(&p.transfer);Vec::new()}
            F::UnpackOpen(p)=>{
                if p.transfer.is_empty() || p.transfer.len()>super::packs::TRANSFER || !matches!(p.policy,api::FilesPolicy::REPLACE|api::FilesPolicy::KEEP|api::FilesPolicy::SKIP) {return Err(io::ErrorKind::InvalidInput.into())}
                if !self.unpacks.is_empty() {return Err(io::ErrorKind::WouldBlock.into())}
                let selected = p.names.len();
                if selected > 100_000 || p.kinds.len() != selected || p.entries > archive::UNPACK_LIMIT || p.bytes > archive::CONTENT {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                if p.kinds.iter().any(|k| !matches!(*k, api::FilesKind::FILE | api::FilesKind::DIRECTORY | api::FilesKind::SYMLINK | api::FilesKind::OTHER))
                    || p.kinds.iter().filter(|&&k| k != api::FilesKind::OTHER).count() as u64 > p.entries {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let target=path(p.target)?;plain(&target)?;
                let names=p.names.into_iter().zip(p.kinds).collect::<BTreeMap<_,_>>();
                if names.len()!=selected || names.is_empty() || names.keys().any(|n|n.is_empty()||matches!(n.as_slice(),b"."|b"..")||n.contains(&b'/')||n.contains(&0)||n.starts_with(archive::STAGING.as_bytes())) {return Err(io::ErrorKind::InvalidInput.into())}
                let count=p.replacements.len();
                let replacements=p.replacements.into_iter().map(|r|(r.name,api::FilesIdentity {device:r.device,inode:r.inode})).collect::<BTreeMap<_,_>>();
                if replacements.len()!=count || replacements.keys().any(|n|!names.contains_key(n)) || (p.policy!=api::FilesPolicy::REPLACE && !replacements.is_empty()) {return Err(io::ErrorKind::InvalidInput.into())}
                let path=target.join(format!("{}{}",archive::STAGING,nonce()?));let folder=archive::stage(&path,p.parent.clone())?;
                let staging=Staging {path:path.clone(),target,folder:identity(&folder),parent:p.parent};
                self.unpacks.insert(p.transfer.clone(),UnpackJob {archive:path.join(archive::ARCHIVE),staging,policy:p.policy,names,entries:p.entries,bytes:p.bytes,strip_executable:p.strip_executable,replacements,stop:stop.clone()});
                encoded::<commands::FilesUnpackOpen>(api::FilesTransfer {transfer:p.transfer,staging:path.into_os_string().into_vec()})
            }
            F::UnpackWrite(p)=>{if p.bytes.len()>8<<20 {return Err(io::ErrorKind::QuotaExceeded.into())}let job=self.unpacks.get(&p.transfer).ok_or(io::ErrorKind::InvalidInput)?;encoded::<commands::FilesUnpackWrite>(api::FilesStaged {bytes:archive::append(&job.staging,&p.bytes)?})}
            F::UnpackClose(p) if !p.commit => {
                let job = self.unpacks.remove(&p.transfer).ok_or(io::ErrorKind::InvalidInput)?;
                archive::discard(&job.staging)?;
                encoded::<commands::FilesUnpackClose>(api::FilesUnpacked::default())
            }
            _=>return Err(io::ErrorKind::InvalidInput.into()),
        })
    }
}
impl Transfers {
    /// Release the transfer table before expanding the archive. Only publication needs exclusive access.
    pub fn commit(transfers: &std::sync::Mutex<Self>, id: &str, access: &std::sync::RwLock<()>) -> io::Result<Vec<u8>> {
        let job = transfers.lock().unwrap().unpacks.remove(id).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(encoded::<commands::FilesUnpackClose>(archive::unpack(&job, access)?))
    }

    pub fn cleanup(&mut self)->io::Result<()> {
        let mut failure=None;
        self.packs.retain(|_,path|match archive::remove_tree(path) {
            Ok(())=>false,Err(error) if error.kind()==io::ErrorKind::NotFound=>false,
            Err(error)=>{failure.get_or_insert(error);true},
        });
        self.unpacks.retain(|_,job|match archive::discard(&job.staging) {
            Ok(())=>false,Err(error)=>{failure.get_or_insert(error);true},
        });
        // Failed paths and their pinned identities remain available to an explicit cleanup owner. Drop performs no I/O.
        failure.map_or(Ok(()),Err)
    }
}
