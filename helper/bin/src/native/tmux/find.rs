//! Reopening a known tmux server: finding it again by its saved key, and restoring a session of it with a control
//! client of the helper's own.
use super::*;

impl Tmux {
    pub fn find(&mut self,owner:u64,call:u64,key:&str)->Result<(),String>{
        if self.closed.contains(&owner){return Err("the tmux restore owner is closing".into())}
        if key.is_empty(){return self.open_default(owner,call,false)}
        if let Some(finding)=self.finding.iter_mut().find(|f|f.key==key&&f.error.is_none()&&f.scan.is_none()){finding.waiters.push((owner,call));return Ok(())}
        self.search(key,vec![(owner,call)],None)
    }
    /// Opens the server `key` names and attaches its sessions (`scan`: of that backend, only those it never had).
    fn search(&mut self,key:&str,waiters:Vec<(u64,u64)>,scan:Option<u16>)->Result<(),String>{
        let (_,endpoint)=endpoint::Endpoint::parse(key).map_err(|e|e.to_string())?;
        let tape=self.tape.as_ref().ok_or("tmux was not initialized")?;
        self.next=self.next.checked_add(1).ok_or("tmux owner identity exhausted")?;let serial=self.next;
        let section=format!("native/tmux/find/{serial}");
        if crate::process::observed::Observed::new(tape.clone(),section.clone()).uid().map_err(|e|e.to_string())?!=endpoint.uid{return Err("the saved tmux server belongs to another account".into())}
        endpoint.validate(tape,&section).map_err(|e|format!("the saved tmux server changed: {e}"))?;
        let peer=crate::channel::Channel::connect(crate::channel::socket::Address::Unix(endpoint.path.clone().into()),tape.clone(),format!("{section}/peer")).map_err(|e|e.to_string())?;
        self.finding.push_back(Finding{serial,key:key.into(),endpoint,waiters,scan,peer:Some(peer),query:None,bytes:Vec::new(),backend:None,sources:Vec::new(),created:Vec::new(),error:None,listed:false,verified:false});Ok(())
    }
    pub(super) fn finding(&mut self,model:&mut mux::Model,panes:&mut BTreeMap<u16,Pane>)->Result<(),String>{
        let Some(mut finding)=self.finding.pop_front()else{return Ok(())};
        let tape=self.tape.as_ref().expect("initialized tmux").clone();let section=format!("native/tmux/find/{}",finding.serial);
        let result=(||->Result<Option<u16>,String>{
            if let Some(error)=&finding.error{return Err(error.clone())}
            if let Some(peer)=&mut finding.peer{
                if !finding.verified{
                    for _ in 0..32{match peer.step().map_err(|e|e.to_string())?{
                        Some(crate::channel::Event::Connected)=>{if peer.peer().map_err(|e|e.to_string())?!=finding.endpoint.server{return Err("the saved tmux socket belongs to another process".into())}finding.endpoint.validate(&tape,&section).map_err(|e|e.to_string())?;finding.verified=true;break},
                        Some(crate::channel::Event::Exit{..}|crate::channel::Event::Eof{..})=>return Err("the saved tmux socket closed".into()),Some(_)=>{},None=>break,
                    }}
                    if !finding.verified{return Ok(None)}
                }
                peer.begin_close().map_err(|e|e.to_string())?;if !peer.finished().map_err(|e|e.to_string())?{return Ok(None)}peer.end().map_err(|e|e.to_string())?;finding.peer=None;
                let mut command=std::process::Command::new(finding.endpoint.program(self.program.as_deref().ok_or("tmux is not available")?));command.args(["-S",&finding.endpoint.path,"list-sessions","-F","#{session_id}"]).env_remove("TMUX").env_remove("TMUX_PANE");
                finding.query=Some(crate::channel::Channel::start(command,tape.clone(),format!("{section}/sessions")).map_err(|e|e.to_string())?);
            }
            if let Some(query)=&mut finding.query{
                let mut exited=false;
                for _ in 0..256{match query.step().map_err(|e|e.to_string())?{
                    Some(crate::channel::Event::Stdout(bytes))=>{if bytes.len()>(32*1024*1024usize).saturating_sub(finding.bytes.len()){return Err("the native tmux session list exceeds its buffer limit".into())}finding.bytes.extend(bytes)},
                    Some(crate::channel::Event::Exit{code:Some(0),signal:None})=>{exited=true;break},Some(crate::channel::Event::Exit{..})=>return Err("the saved tmux server could not list its sessions".into()),Some(_)=>{},None=>break,
                }}
                if !exited{return Ok(None)}query.end().map_err(|e|e.to_string())?;finding.query=None;
                finding.endpoint.validate(&tape,&section).map_err(|e|e.to_string())?;
                let sessions=std::str::from_utf8(&finding.bytes).map_err(|e|e.to_string())?.lines().map(str::to_owned).collect::<Vec<_>>();
                if sessions.is_empty()||sessions.iter().collect::<BTreeSet<_>>().len()!=sessions.len()||sessions.iter().any(|s|s.strip_prefix('$').is_none_or(|s|s.is_empty()||!s.bytes().all(|b|b.is_ascii_digit()))){return Err("the saved tmux server returned no valid native sessions".into())}
                let backend=self.sources.values().find(|s|s.endpoint.as_ref().is_some_and(|e|e.key(&e.identity())==finding.key)).map(|s|s.backend).unwrap_or_else(||model.backend(&format!("tmux:restore:{}",finding.key),mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()}));finding.backend=Some(backend);
                finding.listed=true;
            }
            if finding.listed&&finding.sources.is_empty(){
                let backend=finding.backend.expect("listed backend");let mut selected=Vec::new();
                for session in std::str::from_utf8(&finding.bytes).expect("validated session list").lines(){
                    let matches=self.sources.iter().filter(|(_,source)|source.backend==backend&&!source.expired&&source.adapter.native_session()==Some(session)&&source.endpoint.as_ref().is_some_and(|endpoint|endpoint.key(&endpoint.identity())==finding.key)).collect::<Vec<_>>();
                    if matches.len()>1{return Err("the retained tmux session has multiple owners".into())}
                    if finding.scan.is_some()&&(!matches.is_empty()||self.attached.get(&backend).is_some_and(|known|known.contains(session))){continue}
                    if let Some((_,source))=matches.first()&&(!source.pending.is_empty()||source.opening.is_some()){return Ok(None)}
                    selected.push((session.to_owned(),matches.first().map(|(id,_)|**id)));
                }
                self.attached.entry(backend).or_default().extend(selected.iter().map(|(session,_)|session.clone()));
                for (session,origin) in selected{
                    if let Some(origin)=origin{
                        let source=self.sources.get_mut(&origin).expect("selected retained source");
                        if source.active{let mut outgoing=Vec::new();source.adapter.refresh(&mut outgoing);Self::write(origin,source,outgoing,panes)?;}
                        else{source.opening=Some(Opening{session,started:false,ready:false,error:None});}
                        finding.sources.push(origin);
                    }else{
                        self.next=self.next.checked_add(1).ok_or("tmux owner identity exhausted")?;let origin=u64::from(u16::MAX).checked_add(self.next).ok_or("tmux owner identity exhausted")?;
                        let mut source=Source::new(backend,self.uuid()?,None);source.endpoint=Some(finding.endpoint.clone());source.active=false;source.opening=Some(Opening{session,started:false,ready:false,error:None});
                        self.sources.insert(origin,source);finding.sources.push(origin);finding.created.push(origin);
                    }
                }
            }
            if finding.listed{
                for origin in &finding.sources{
                    let source=self.sources.get(origin).ok_or("a restored tmux controller disappeared")?;
                    if let Some(error)=source.opening.as_ref().and_then(|o|o.error.as_ref()){return Err(error.clone())}
                    if source.opening.as_ref().is_some_and(|o|!o.ready){return Ok(None)}
                    if !source.active{return Err("a restored tmux controller ended before its snapshot".into())}
                    if !source.adapter.ready(){return Ok(None)}
                }
                finding.endpoint.validate(&tape,&section).map_err(|e|e.to_string())?;
                for origin in &finding.sources{let source=self.sources.get_mut(origin).expect("restored source");if source.opening.is_some(){
                    // A restore opens its native session: what it shows is no longer detached.
                    if let Some(mut selection)=source.adapter.native_session().and_then(|session|model.nodes().keys().find(|&&node|source.adapter.key(node)==Some(session))).and_then(|&node|source.selection(node,model).ok()){
                        selection.panes=model.nodes().iter().filter(|(_,n)|matches!(n.body,Body::Pane(_))).filter_map(|(&node,_)|source.adapter.key(node).map(str::to_owned)).collect();
                        source.restored(&selection,model,false);
                    }
                    source.adopt(panes);self.revision=self.revision.checked_add(1).expect("tmux adoption revision exhausted");source.opening=None;}}
                return Ok(finding.backend)
            }Ok(None)
        })();
        match result{
            Ok(Some(backend))=>{for (owner,call) in finding.waiters{self.finished.push((owner,call,api::Outcome::Ok(api::MuxFound{id:backend}.encoded())));}if let Some(scanned)=finding.scan{self.scanned(scanned);}return Ok(())},
            Err(error)=>{finding.error.get_or_insert(error);},Ok(None)=>{},
        }
        if finding.error.is_some(){
            let mut done=Self::join([&mut finding.peer,&mut finding.query].into_iter(),&mut finding.error);
            for origin in &finding.sources{if let Some(source)=self.sources.get_mut(origin)&&source.opening.is_some(){source.end(finding.error.clone().expect("failed finding"));done&=Self::join([&mut source.peer,&mut source.channel].into_iter(),&mut finding.error);}}
            if done{
                // A rescan's sessions whose clients it drops here are not had: the next notification lists them again.
                if let (Some(backend),Some(_))=(finding.backend,finding.scan){for origin in &finding.created{if let Some(session)=self.sources.get(origin).and_then(|s|s.opening.as_ref()).map(|o|o.session.clone())&&let Some(known)=self.attached.get_mut(&backend){known.remove(&session);}}}
                for origin in &finding.sources{if let Some(source)=self.sources.get_mut(origin){source.opening=None;}}
                for origin in finding.created{if let Some(source)=self.sources.remove(&origin){let ids=model.nodes().keys().filter(|id|source.adapter.key(**id).is_some()).copied().collect::<Vec<_>>();for id in ids{model.remove(id);panes.remove(&id);}}}
                if let Some(backend)=finding.backend&& !self.sources.values().any(|s|s.backend==backend){model.remove(backend);}
                for (owner,call) in finding.waiters{self.finished.push((owner,call,api::Outcome::Error(finding.error.as_ref().expect("failed finding").clone())));}
                // A failed rescan (the server just exited, a session ended before its client attached) adds nothing; the next
                // notification lists again.
                if let Some(scanned)=finding.scan{note!("dispatch-helper: a tmux session rescan failed: {}",finding.error.as_deref().unwrap_or_default());self.scanned(scanned);}
                return Ok(())
            }
        }
        self.finding.push_front(finding);Ok(())
    }
    /// `%sessions-changed` on a backend opened by its server (`find`: every reconnect, the phone's open): its sessions
    /// are listed again and those made since are attached as the open attached those it listed (upstream open.rs
    /// sessions_changed), so a session started outside Dispatch shows as a space. A session the backend ever had a
    /// client for is never attached again (`attached`): one the app detached stays detached, an ended one stays gone.
    /// Notifications while the list is read coalesce into one more read.
    pub(super) fn rescan(&mut self){
        let changed=self.sources.values_mut().filter_map(|s|std::mem::take(&mut s.sessions_changed).then_some(s.backend)).collect::<BTreeSet<_>>();
        for backend in changed{
            if let Some(again)=self.scans.get_mut(&backend){*again=true;continue}
            self.scan(backend);
        }
    }
    fn scan(&mut self,backend:u16){
        let Some(key)=self.scannable(backend)else{return};
        self.scans.insert(backend,false);
        if let Err(error)=self.search(&key,Vec::new(),Some(backend)){note!("dispatch-helper: a tmux session rescan could not start: {error}");self.scans.remove(&backend);}
    }
    /// The server key of a backend a rescan lists: one the helper opened by its server, with a client of its own that
    /// runs and nothing opening. A typed `tmux -CC` (a claimed stream, `carrier`) shows its own session only.
    pub(super) fn scannable(&self,backend:u16)->Option<String>{
        let sources=self.sources.values().filter(|s|s.backend==backend).collect::<Vec<_>>();
        if sources.iter().any(|s|s.carrier.is_some()||s.opening.is_some())||!sources.iter().any(|s|s.active&&s.channel.is_some()){return None}
        let endpoint=sources.iter().find_map(|s|s.endpoint.as_ref())?;let key=endpoint.key(&endpoint.identity());
        (!self.finding.iter().any(|f|f.key==key)).then_some(key)
    }
    fn scanned(&mut self,backend:u16){if self.scans.remove(&backend)==Some(true){self.scan(backend);}}
    /// One step of reopening `session` with a client of the helper's own: true once that client started (closing the
    /// earlier one and verifying the server may take several steps).
    pub(super) fn restore(origin:u64,source:&mut Source,tape:&crate::tape::Tape,program:&str,model:&mut mux::Model,panes:&mut BTreeMap<u16,Pane>,session:&str)->Result<bool,String>{
        let endpoint=source.endpoint.as_ref().ok_or("the retained tmux server identity is unavailable")?;
        let section=format!("native/tmux/{origin}/restore");
        if source.peer.is_none(){
            if let Some(channel)=&mut source.channel{channel.begin_close().map_err(|e|e.to_string())?;if !channel.finished().map_err(|e|e.to_string())?{return Ok(false)}channel.end().map_err(|e|e.to_string())?;source.channel=None;}
            endpoint.validate(tape,&section).map_err(|e|format!("the retained tmux endpoint changed: {e}"))?;
            source.serial=source.serial.checked_add(1).ok_or("tmux restore identity exhausted")?;
            source.peer=Some(crate::channel::Channel::connect(crate::channel::socket::Address::Unix(endpoint.path.clone().into()),tape.clone(),format!("{section}/{}/peer",source.serial)).map_err(|e|e.to_string())?);
        }
        let peer=source.peer.as_mut().expect("verifying peer");
        if !source.verified{
            let mut connected=false;
            for _ in 0..32{match peer.step().map_err(|e|e.to_string())?{Some(crate::channel::Event::Connected)=>{connected=true;break},Some(crate::channel::Event::Eof{..}|crate::channel::Event::Exit{..})=>return Err("the retained tmux socket closed".into()),Some(_)=>{},None=>break}}
            if !connected{return Ok(false)}
            if peer.peer().map_err(|e|e.to_string())?!=endpoint.server{return Err("the retained tmux socket belongs to another process".into())}
            endpoint.validate(tape,&section).map_err(|e|e.to_string())?;source.verified=true;
        }
        peer.begin_close().map_err(|e|e.to_string())?;if !peer.finished().map_err(|e|e.to_string())?{return Ok(false)}peer.end().map_err(|e|e.to_string())?;source.peer=None;source.verified=false;
        let mut command=std::process::Command::new(endpoint.program(program));command.args(["-S",&endpoint.path,"-C","attach-session","-t",session]).env_remove("TMUX").env_remove("TMUX_PANE");
        source.channel=Some(crate::channel::Channel::start(command,tape.clone(),format!("{section}/{}/client",source.serial)).map_err(|e|e.to_string())?);
        source.lines=mux::Lines::new(32*1024*1024);source.capture=Default::default();source.trailer=None;source.control.clear();source.controller=None;source.available.clear();source.sized=false;source.active=true;source.ended=false;source.refused=None;source.lost=None;let mut out=Vec::new();source.adapter.start(model,&mut out);
        Self::write(origin,source,out,panes).map(|()|true)
    }
}
