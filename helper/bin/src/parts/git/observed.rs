//! The raw native observations Git policy consumes, encoded only with generated SystemValue.
use super::*;
use std::os::unix::{ffi::{OsStrExt,OsStringExt},process::ExitStatusExt};
use crate::value;
pub(super) struct Raw{pub tape:crate::tape::Tape,pub section:String,pub source:Arc<dyn super::super::source::Io>,pub root:PathBuf,pub cancel:crate::io::Descriptor}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
impl Raw {
    /// The same observations on a section of their own.
    pub fn on(&self,part:&str)->Self{Self{tape:self.tape.clone(),section:format!("{}/{part}",self.section),source:self.source.clone(),root:self.root.clone(),cancel:self.cancel.clone()}}
    pub fn image(&self)->io::Result<Option<PathBuf>>{
        let bytes=self.observe("image",Vec::new(),||Ok(std::env::current_exe().map_or_else(|_|value::null(),|path|value::bytes(path.as_os_str().as_bytes())).encoded()))?;
        let root=value::read(&bytes)?;let view=value::view(&root);
        let path=if view.is_null(){None}else{Some(PathBuf::from(OsString::from_vec(view.bytes().ok_or_else(invalid)?.into())))};
        Ok(path.filter(|path|path.is_absolute()&&self.kind(path).unwrap_or(0)==1))
    }
    fn observe(&self,operation:&str,args:Vec<u8>,live:impl FnOnce()->io::Result<Vec<u8>>)->io::Result<Vec<u8>> {
        self.tape.call(&self.section,operation,args.clone(),||self.source.call(&self.root,operation,&args,self.cancel.host()?,Box::new(live)))
    }
    pub fn environment(&self)->io::Result<Vec<(OsString,OsString)>>{
        let bytes=self.observe("environment",Vec::new(),||Ok(value::list(std::env::vars_os().filter(|(name,_)|kept(name)).map(|(name,value)|value::list(vec![value::bytes(name.as_bytes()),value::bytes(value.as_bytes())])).collect()).encoded()))?;
        let root=value::read(&bytes)?;value::view(&root).array().ok_or_else(invalid)?.map(|entry|{let fields=entry.array().ok_or_else(invalid)?.collect::<Vec<_>>();if fields.len()!=2{return Err(invalid())}Ok((OsString::from_vec(fields[0].bytes().ok_or_else(invalid)?.into()),OsString::from_vec(fields[1].bytes().ok_or_else(invalid)?.into())))}).collect()
    }
    pub fn trusted(&self,name:&str,directories:&[PathBuf],administrators:bool)->io::Result<Option<PathBuf>>{
        let args=value::list(vec![value::text(name),value::list(directories.iter().map(|p|value::bytes(p.as_os_str().as_bytes())).collect()),value::boolean(administrators)]).encoded();
        let bytes=self.observe("trusted",args,||Ok(super::trusted::trusted(name,directories,administrators).map_or_else(value::null,|p|value::bytes(p.as_os_str().as_bytes())).encoded()))?;
        let root=value::read(&bytes)?;let view=value::view(&root);Ok(if view.is_null(){None}else{Some(PathBuf::from(OsString::from_vec(view.bytes().ok_or_else(invalid)?.into())))})
    }
    pub fn collect(&self,command:Command,deadline:Duration,limit:usize,errors:usize,stop:&crate::collect::Stop)->io::Result<crate::collect::Ran>{
        let args=value::list(vec![value::bytes(command.get_program().as_bytes()),value::list(command.get_args().map(|a|value::bytes(a.as_bytes())).collect()),value::list(command.get_envs().map(|(k,v)|value::list(vec![value::bytes(k.as_bytes()),v.map_or_else(value::null,|v|value::bytes(v.as_bytes()))])).collect()),value::unsigned(deadline.as_millis().try_into().map_err(|_|invalid())?),value::unsigned(limit as u64),value::unsigned(errors as u64)]).encoded();
        let bytes=self.observe("collect",args,||{let ran=crate::collect::cancellable(command,Some(Instant::now()+deadline),limit,errors,stop)?;Ok(value::list(vec![value::signed(ran.status.into_raw() as i64),value::bytes(&ran.stdout),value::bytes(&ran.stderr),value::boolean(ran.truncated)]).encoded())})?;
        let root=value::read(&bytes)?;let fields=value::view(&root).array().ok_or_else(invalid)?.collect::<Vec<_>>();if fields.len()!=4{return Err(invalid())}
        Ok(crate::collect::Ran{status:std::process::ExitStatus::from_raw(i32::try_from(fields[0].signed().ok_or_else(invalid)?).map_err(|_|invalid())?),stdout:fields[1].bytes().ok_or_else(invalid)?.into(),stderr:fields[2].bytes().ok_or_else(invalid)?.into(),truncated:fields[3].boolean().ok_or_else(invalid)?})
    }
    pub fn file(&self,path:&Path)->io::Result<Option<String>>{
        let bytes=self.observe("read",value::bytes(path.as_os_str().as_bytes()).encoded(),||{let metadata=std::fs::metadata(path)?;if !metadata.is_file()||metadata.len()>4096{return Ok(value::null().encoded())}let mut bytes=Vec::new();std::fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;Ok(if bytes.len()>4096{value::null()}else{value::bytes(&bytes)}.encoded())})?;
        let root=value::read(&bytes)?;let view=value::view(&root);if view.is_null(){return Ok(None)}Ok(String::from_utf8(view.bytes().ok_or_else(invalid)?.into()).ok())
    }
    pub fn kind(&self,path:&Path)->io::Result<u64>{
        let bytes=self.observe("metadata",value::bytes(path.as_os_str().as_bytes()).encoded(),||{let metadata=std::fs::metadata(path)?;Ok(value::unsigned(if metadata.is_file(){1}else if metadata.is_dir(){2}else{0}).encoded())})?;
        let root=value::read(&bytes)?;value::view(&root).unsigned().ok_or_else(invalid)
    }
}
