//! Retained Herdr launch context, separate from a foreground client's process identity.
use std::{collections::BTreeMap,io,path::{Component,Path,PathBuf},process::Command};

/// The only client variables Herdr carries. No per-launch Dispatch control is one; the explicit isolation root is, so
/// agents in Herdr panes resolve the hook registry their helper publishes under (hooks::forward).
pub(super) const NAMES:&[&str]=&["HOME","PATH","SHELL","TERM","LANG","LC_ALL","XDG_CONFIG_HOME","HERDR_CONFIG_PATH","XDG_DATA_HOME","HERDR_SESSION","HERDR_SOCKET_PATH","HERDR_ENV","DISPATCH_TEST_ROOT"];
#[derive(Clone)]
pub(super) struct Config {
    pub program:PathBuf,pub socket:PathBuf,pub session:String,pub directory:PathBuf,pub environment:BTreeMap<String,String>,
    /// Only a default server starts in the helper's own context; foreground clients have their observed context.
    pub parent:Option<Vec<String>>,
    /// What the shells a server started here get beneath its context: its opening's (Native::herdr).
    pub shells:Vec<(String,String)>,
}
impl Config {
    pub fn inherited(program:PathBuf,directory:PathBuf,home:&Path,tape:&crate::tape::Tape,section:&str,explicit:Option<String>)->io::Result<Self>{
        use crate::value;
        let bytes=tape.call(section,"context",Vec::new(),||{
            let selected=value::list(NAMES.iter().filter_map(|name|std::env::var(name).ok().map(|value|value::list(vec![value::text(name),value::text(&value)]))).collect());
            let removed=value::list(std::env::vars_os().filter_map(|(name,_)|name.into_string().ok()).filter(|name|name.starts_with("DISPATCH_")||name.starts_with("GHOSTTY_")||name.starts_with("HERDR_")).map(|name|value::text(&name)).collect());
            Ok(value::map(vec![("selected",selected),("removed",removed)]).encoded())
        })?;
        let row=value::read(&bytes)?;let row=value::view(&row);
        let mut environment=BTreeMap::new();
        for pair in row.get("selected").and_then(value::View::array).ok_or(io::ErrorKind::InvalidData)?{
            let mut pair=pair.array().ok_or(io::ErrorKind::InvalidData)?;
            let name=pair.next().and_then(value::View::string).filter(|name|NAMES.contains(name)).ok_or(io::ErrorKind::InvalidData)?;
            let value=pair.next().and_then(value::View::string).ok_or(io::ErrorKind::InvalidData)?;
            if pair.next().is_some()||environment.insert(name.into(),value.into()).is_some(){return Err(io::ErrorKind::InvalidData.into())}
        }
        let removed=row.get("removed").and_then(value::View::array).ok_or(io::ErrorKind::InvalidData)?.map(|name|name.string().filter(|name|name.starts_with("DISPATCH_")||name.starts_with("GHOSTTY_")||name.starts_with("HERDR_")).map(str::to_owned).ok_or_else(||io::Error::from(io::ErrorKind::InvalidData))).collect::<io::Result<Vec<_>>>()?;
        let mut config=Self::new(program,directory,environment,home,explicit)?;config.parent=Some(removed);Ok(config)
    }
    pub fn binary(&self)->io::Result<PathBuf>{let stem=self.socket.file_stem().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();Ok(self.socket.with_file_name(format!("{stem}-client.sock")))}
    pub fn new(program:PathBuf,directory:PathBuf,mut environment:BTreeMap<String,String>,home:&Path,explicit:Option<String>)->io::Result<Self>{
        let session=explicit.as_ref().or_else(||environment.get("HERDR_SESSION")).cloned().unwrap_or_else(||"default".into());
        if !directory.is_absolute(){return Err(io::ErrorKind::InvalidInput.into())}
        if session.is_empty()||session=="."||session==".."||session.len()>64
            ||!session.bytes().all(|byte|byte.is_ascii_alphanumeric()||b"._-".contains(&byte)){return Err(io::Error::new(io::ErrorKind::InvalidInput,"Invalid herdr session name."))}
        let home=environment.get("HOME").map(Path::new).unwrap_or(home);
        let socket=explicit.is_none().then(||environment.get("HERDR_SOCKET_PATH")).flatten().map(PathBuf::from).unwrap_or_else(||{
            let base=environment.get("XDG_CONFIG_HOME").map(Path::new).filter(|p|p.is_absolute()).map(PathBuf::from).unwrap_or_else(||home.join(".config")).join("herdr");
            if session=="default"{base.join("herdr.sock")}else{base.join("sessions").join(&session).join("herdr.sock")}
        });
        let socket=if socket.is_absolute(){socket}else{directory.join(socket)};let mut normalized=PathBuf::new();
        for part in socket.components(){match part{Component::ParentDir=>{normalized.pop();},Component::CurDir=>{},_=>normalized.push(part.as_os_str())}}
        environment.insert("HERDR_SOCKET_PATH".into(),normalized.to_string_lossy().into_owned());environment.insert("HERDR_SESSION".into(),session.clone());
        Ok(Self{program,socket:normalized,session,directory,environment,parent:None,shells:Vec::new()})
    }
    /// Persistent server strips all inherited Herdr controls; sidecars use only their explicitly supplied relay.
    pub fn environment(&self,server:bool)->BTreeMap<String,String>{
        self.environment.iter().filter(|(name,_)|if server{!name.starts_with("HERDR_")}else{!["HERDR_ENV","HERDR_SOCKET_PATH","HERDR_CLIENT_SOCKET_PATH"].contains(&name.as_str())})
            .map(|(name,value)|(name.clone(),value.clone())).collect()
    }
    /// What a pane the helper creates in Herdr gets: the app's and the shell integration (Native::herdr) beneath this context.
    pub fn pane(&self,environment:&[(String,String)])->BTreeMap<String,String>{environment.iter().cloned().chain(self.environment(true)).collect()}
    pub fn server(&self)->Command{
        let mut command=Command::new(&self.program);command.arg("server").current_dir(&self.directory);
        if let Some(names)=&self.parent{for name in names{command.env_remove(name);}}else{command.env_clear();}
        command.envs(self.shells.iter().cloned()).envs(self.environment(true))
            .env("HERDR_SOCKET_PATH",&self.socket).env("HERDR_SESSION",&self.session);command
    }
}

#[cfg(test)]
#[path="config.test.rs"]
mod tests;
