//! Native window metadata groups complete windows without changing their pane ownership.
use super::Tmux;
use crate::{Body,Id,Model,Session,json};
use std::collections::BTreeMap;

#[derive(Clone,Debug)]
pub struct Affinity {pub group:String,pub name:String,pub order:u64,pub directory:Option<bool>,pub creation:Option<String>}
fn identity(value:&str)->Option<String>{
    (value.split('-').map(str::len).collect::<Vec<_>>()==[8,4,4,4,12]
        &&value.bytes().all(|b|b==b'-'||b.is_ascii_hexdigit())).then(||value.to_ascii_uppercase())
}
impl Affinity {
    pub fn parse(text:&str)->Option<Self>{
        if text.len()>16384{return None}
        let json=json::parse(text.as_bytes()).ok()?;let value=json.root();
        let name=value.get("name")?.str()?;let order=value.get("order")?.f64()?;
        if value.get("version")?.f64()?!=1.0||name.is_empty()||name.len()>4096||!(0.0..1_000_000.0).contains(&order)||order.fract()!=0.0{return None}
        let directory=match value.get("usesDirectoryName"){None=>None,Some(v) if v.is_null()=>None,Some(v)=>Some(v.bool()?)};
        let creation=match value.get("creation"){None=>None,Some(v) if v.is_null()=>None,Some(v)=>Some(identity(v.str()?)?)};
        Some(Self{group:identity(value.get("group")?.str()?)?,name:name.into(),order:order as u64,directory,creation})
    }
    pub fn encoded(&self)->String{
        let string=|text:&str|{let mut out=Vec::new();json::string(&mut out,text.as_bytes());String::from_utf8(out).expect("JSON string is UTF-8").replace('\u{7f}',"\\u007f")};
        let mut text=format!("{{\"version\":1,\"group\":{},\"name\":{},\"order\":{}",string(&self.group),string(&self.name),self.order);
        if let Some(v)=self.directory{text.push_str(&format!(",\"usesDirectoryName\":{v}"));}
        if let Some(v)=&self.creation{text.push_str(&format!(",\"creation\":{}",string(v)));}
        text.push('}');text
    }
    pub fn option(&self,target:&str,overwrite:bool)->String{
        format!("set-option -w{} -t {} @dispatch-window {}",if overwrite{""}else{"oq"},super::quote(target),super::quote(&self.encoded()))
    }
}

#[derive(Debug,Default)]
pub(super) struct Groups {pub windows:BTreeMap<Id,Affinity>,roots:BTreeMap<String,Id>,pub active:Option<Id>,focused:Option<Affinity>,
    /// The native session's name as tmux has it now (snapshots, `%session-renamed`): its own space's when chosen.
    pub native_name:Option<String>}
impl Tmux {
    pub fn affinity(&self,window:Id)->Option<&Affinity>{self.groups.windows.get(&window)}
    pub fn focused(&self)->Option<&Affinity>{self.groups.active.and_then(|id|self.groups.windows.get(&id)).or(self.groups.focused.as_ref())}
    pub fn native_session(&self)->Option<&str>{self.session.and_then(|id|self.keys.key(id))}
    /// The public session is a logical window group; the native session remains the controller identity.
    pub(super) fn group(&mut self,model:&mut Model){
        let Some(native)=self.session else{return};
        self.groups.windows.retain(|id,_|model.node(*id).is_some());
        let windows=self.keys.ids().filter(|(key,id)|key.starts_with('@')&&model.node(*id).is_some()).map(|(_,id)|id).collect::<Vec<_>>();
        let fallback=self.focused().or_else(||self.groups.windows.values().next()).cloned();
        let Some(fallback)=fallback else{return};
        if self.groups.active.is_some_and(|id|windows.contains(&id)){self.groups.focused=Some(fallback.clone());}
        let mut groups=BTreeMap::<String,Vec<(u64,Id,Affinity)>>::new();
        for window in windows{
            let value=self.groups.windows.get(&window).cloned().unwrap_or_else(||Affinity{order:self.keys.key(window).and_then(|k|k.strip_prefix('@')?.parse().ok()).unwrap_or(0),..fallback.clone()});
            groups.entry(value.group.clone()).or_default().push((value.order,window,value));
        }
        let mut roots=Vec::new();let mut active=None;
        let number=|id:Id|self.keys.key(id).and_then(|k|k.strip_prefix('@')?.parse::<u64>().ok()).unwrap_or(0);
        // Groups in the order tmux made their windows (upstream publishes them as its window list meets them), not by
        // their keys: a key is a random identity, and two spaces made in a row came out either way round.
        let mut groups=groups.into_iter().map(|(key,mut members)|{
            members.sort_by_key(|(order,id,_)|(*order,number(*id)));
            (members.iter().map(|(_,id,_)|number(*id)).min(),key,members)
        }).collect::<Vec<_>>();
        groups.sort_by_key(|(first,_,_)|*first);
        for (_,key,members) in groups{
            let root=if let Some(root)=self.groups.roots.get(&key).copied().filter(|id|model.node(*id).is_some()){root}else{
                let root=if self.groups.roots.is_empty(){native}else{let name=format!("group:{key}");self.keys.bounded(model,&name,super::NODES,||(format!("{}:{name}",self.backend),Body::Session(Session::default()))).unwrap_or(native)};
                self.groups.roots.insert(key,root);root
            };
            let directory=members.iter().find_map(|(_,id,_)|model.resolve(*id).and_then(|id|model.node(id)).and_then(|n|if let Body::Pane(p)=&n.body{Some(p.directory.as_str())}else{None}));
            // The session's own space (its native root) takes the session's name when someone chose it.
            let session=(root==native).then(||self.groups.native_name.as_deref()).flatten();
            let name=display(&members[0].2,directory.map(std::path::Path::new),session);
            let windows=members.iter().map(|(_,id,_)|*id).collect::<Vec<_>>();
            let focused=self.groups.active.filter(|id|windows.contains(id));
            if focused.is_some(){active=Some(root)}
            model.edit(root,|s:&mut Session|{s.name=name;s.windows=windows;s.active=focused.or_else(||s.active.filter(|id|s.windows.contains(id))).or_else(||s.windows.first().copied());});
            roots.push(root);
        }
        // Each control client owns one native session; its snapshot cannot replace another client's roots.
        let owned=self.groups.roots.values().copied().chain(Some(native)).collect::<std::collections::BTreeSet<_>>();
        model.edit(self.backend,|b:&mut crate::Backend|{
            let at=b.sessions.iter().position(|id|owned.contains(id)).unwrap_or(b.sessions.len());let previous=b.active;
            b.sessions.retain(|id|!owned.contains(id));let at=at.min(b.sessions.len());b.sessions.splice(at..at,roots);
            b.active=previous.filter(|id|!owned.contains(id)&&b.sessions.contains(id)).or(active).or_else(||previous.filter(|id|b.sessions.contains(id))).or_else(||b.sessions.first().copied());
        });
        let empty=self.groups.roots.iter().filter(|(_,id)|**id!=native&&model.node(**id).is_some_and(|n|matches!(&n.body,Body::Session(s) if s.windows.is_empty()))).map(|(key,id)|(key.clone(),*id)).collect::<Vec<_>>();
        for (key,id) in empty{model.remove(id);self.groups.roots.remove(&key);}
    }
}

/// A space's name. One given in Dispatch (`usesDirectoryName` false, or a value without it) stays. A space that
/// follows its folder takes its session's name when it is the session's own space (`session`, read live) and someone
/// chose that name, else its first pane's folder, else the stored name (the session's when it was first grouped).
pub(crate) fn display(value:&Affinity,directory:Option<&std::path::Path>,session:Option<&str>)->String{
    if value.directory!=Some(true){return value.name.clone()}
    if let Some(name)=session.filter(|name|chosen(name)){return name.into()}
    if let Some(path)=directory.filter(|path|path.is_absolute()){
        return path.file_name().map(|name|name.to_string_lossy().into_owned()).unwrap_or_else(||"/".into());
    }
    value.name.clone()
}
/// Whether a session's name was chosen (`new-session -s`, `rename-session`, a restore plugin): tmux names a session
/// it was not given a name for by a number, as Dispatch's own `new-session -d` and a bare `tmux` leave it.
pub(crate) fn chosen(name:&str)->bool{!name.is_empty()&&!name.bytes().all(|byte|byte.is_ascii_digit())}

#[cfg(test)]
#[path = "affinity.test.rs"]
mod tests;
