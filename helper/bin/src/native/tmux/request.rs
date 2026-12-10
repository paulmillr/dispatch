//! A mux request as the tmux commands that do it, and the tree change that confirms it was done.
use super::*;

/// The tmux commands a mux.command runs: each answers with exactly one control reply (upstream 2dc162c9 prefix.rs, the app's
/// PrefixKeys.swift `forwardable`).
const FORWARDABLE: [&str; 23] = ["select-pane", "selectp", "last-pane", "lastp", "select-window", "selectw", "last-window", "last", "select-layout", "selectl", "next-layout", "nextl", "previous-layout", "prevl", "resize-pane", "resizep", "swap-pane", "swapp", "rotate-window", "rotatew", "swap-window", "swapw", "send-prefix"];

#[cfg(test)]
mod tests {
    use super::*;
    fn prepared()->std::process::Command{
        let mut command=std::process::Command::new("/bin/bash");
        command.args(["--noprofile","--norc","-p","-c","exec \"$SHELL\" --posix -il"])
            .env("SHELL","/bin/bash").env("TERM","xterm-256color").env("DISPATCH_SSH_HELPER","/fixture/helper")
            .env("ZDOTDIR","/fixture/run/startup-1").env("ENV","/fixture/run/startup-1/bashrc")
            .env("HISTFILE","/home/sam/.bash_history").env("DISPATCH_SSH_BASH_HISTORY","1").env("GHOSTTY_BASH_INJECT","1")
            .env("POSIXLY_CORRECT","1").env("BASH_FUNC_codex%%","() { command codex; }").env_remove("DISPATCH_SSH_TOKEN");
        command
    }
    #[test]
    fn the_server_command_starts_unless_it_is_the_prepared_shell(){
        let bash=std::ffi::OsStr::new("/bin/bash");
        assert!(!server_default(bash,"/bin/bash",""));
        assert!(server_default(bash,"/bin/zsh",""));
        assert!(server_default(bash,"/bin/bash","exec /usr/bin/tail -f /dev/null"));
        assert!(server_default(bash,"","reattach-to-user-namespace -l bash"));
    }
    #[test]
    fn a_prepared_shell_keeps_its_command_and_whole_environment(){
        let request=launch(&prepared(),false).unwrap();let words=request.iter().map(|w|w.0.as_str()).collect::<Vec<_>>();
        assert_eq!(&words[words.iter().position(|w|*w=="--").unwrap()..],
            ["--","env","-u","DISPATCH_SSH_TOKEN","/bin/bash","--noprofile","--norc","-p","-c","exec \"$SHELL\" --posix -il"]);
        for pair in ["ENV=/fixture/run/startup-1/bashrc","SHELL=/bin/bash","HISTFILE=/home/sam/.bash_history","POSIXLY_CORRECT=1"]{assert!(words.contains(&pair),"{pair}");}
    }
    #[test]
    fn the_server_command_gets_only_variables_any_shell_may_inherit(){
        let request=launch(&prepared(),true).unwrap();let words=request.iter().map(|w|w.0.as_str()).collect::<Vec<_>>();
        assert!(!words.contains(&"--"));
        assert_eq!(words.iter().filter(|w|**w!="-e").copied().collect::<Vec<_>>(),
            ["BASH_FUNC_codex%%=() { command codex; }","DISPATCH_SSH_HELPER=/fixture/helper","DISPATCH_SSH_TOKEN=","TERM=xterm-256color","ZDOTDIR=/fixture/run/startup-1"]);
        for name in ["SHELL","ENV","BASH_ENV","HISTFILE","GHOSTTY_BASH_RCFILE","DISPATCH_SSH_BASH_ENV_SET","POSIXLY_CORRECT"]{assert!(!shell_neutral(name),"{name}");}
        for name in ["ZDOTDIR","XDG_DATA_DIRS","DISPATCH_SSH_HELPER","GHOSTTY_ZSH_ZDOTDIR","PATH"]{assert!(shell_neutral(name),"{name}");}
    }
    /// A prefix binding forwarded as mux.command is the server's text, read from its stream: none of a shell's command,
    /// substitution, pipe or redirection characters goes out, so a line a shell reads instead of tmux runs nothing.
    #[test]
    fn a_forwarded_binding_carries_no_shell_text(){
        let mut model=mux::Model::new();
        let backend=model.backend("tmux:test",mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
        let mut adapter=mux::tmux::Tmux::new(true,backend);
        let mut run=|text:&str|{
            let request=api::command::Mux::Command(api::MuxCommandParams{node:backend,text:text.into()});
            let mut out=Vec::new();
            Tmux::command(&mut adapter,&mut BTreeMap::new(),&mut BTreeMap::new(),false,&mut false,&BTreeSet::new(),&mut model,&request,None,None,&mut out).map(|()|out.len())
        };
        for text in ["select-pane -L","resize-pane -Z","select-window -t :=1","select-layout even-horizontal","send-prefix"]{assert_eq!(run(text),Ok(1),"{text}");}
        for text in ["select-pane -t %1 && touch x","select-pane $(touch x)","select-pane `touch x`","select-pane (touch x)","select-pane !touch","select-pane $HOME","select-pane -t x | sh","select-pane > x","select-pane < x","select-pane;touch x","select-pane -t x;"]{
            assert!(run(text).is_err(),"{text}");
        }
    }
}

/// An ordinary pane starts the server's command, unless its default is the shell the helper prepared.
fn server_default(program:&std::ffi::OsStr,shell:&str,command:&str)->bool{!command.is_empty()||program.to_str()!=Some(shell)}

/// Variables that name or drive the prepared shell cannot drive an arbitrary server command, including a prepared
/// POSIXLY_CORRECT override. Inherited server variables are left to its own command.
fn shell_neutral(name:&str)->bool{
    !matches!(name,"SHELL"|"ENV"|"BASH_ENV"|"HISTFILE"|"POSIXLY_CORRECT")&&!name.starts_with("GHOSTTY_BASH_")&&!name.starts_with("DISPATCH_SSH_BASH_")
}

/// Environment followed by the prepared command, or just shell-neutral environment for the server's command.
fn launch(command:&std::process::Command,replaced:bool)->Result<Vec<(String,bool)>,String>{
    let text=|value:&std::ffi::OsStr,what:&str|value.to_str().map(str::to_owned).ok_or_else(||format!("the tmux launch {what} is not UTF-8"));
    let mut request=Vec::new();
    for (name,value) in command.get_envs(){
        let name=text(name,"environment")?;
        match value{
            Some(value) if !replaced||shell_neutral(&name)=>request.extend([("-e".into(),false),(format!("{name}={}",text(value,"environment")?),true)]),
            None if replaced=>request.extend([("-e".into(),false),(format!("{name}="),true)]),_=>{},
        }
    }
    if replaced{return Ok(request)}
    request.extend([("--".into(),false),("env".into(),false)]);
    for (name,value) in command.get_envs(){if value.is_none(){request.extend([("-u".into(),false),(text(name,"environment")?,true)]);}}
    for arg in std::iter::once(command.get_program()).chain(command.get_args()){request.push((text(arg,"argument")?,true));}
    Ok(request)
}

/// A control client's first per-window size would otherwise count its default 80x24 for the other windows. Steady
/// clients first take the session's active window size, once per client, leaving every unsized sibling as it was.
pub(super) fn grid_commands(steady:bool,sized:&mut bool,whole:(u16,u16),window:&str,size:(u16,u16))->Vec<String>{
    let mut commands=Vec::new();
    if steady&&!*sized&&(1..=10000).contains(&whole.0)&&(1..=10000).contains(&whole.1){
        *sized=true;commands.push(format!("refresh-client -C {}x{}",whole.0,whole.1));
    }
    commands.push(format!("refresh-client -C {window}:{}x{}",size.0,size.1));commands
}

impl Tmux {
    pub(super) fn command(adapter:&mut mux::tmux::Tmux,sizes:&mut BTreeMap<u16,(u16,u16)>,available:&mut BTreeMap<u16,(u16,u16)>,steady:bool,sized:&mut bool,hidden:&BTreeSet<String>,model:&mut mux::Model,request:&api::command::Mux,group:Option<&str>,creation:Option<&mut Creation>,out:&mut Vec<Out>)->Result<(),String>{
        use api::command::Mux as C;
        let command=match request{
            C::Prefix(p)=>{
                let pane=model.resolve(p.node).ok_or("the tmux node has no active pane")?;
                let target=adapter.key(pane).ok_or("the tmux prefix target is not known")?.to_owned();
                for query in super::prefix::queries(&target){adapter.request(query,out);}
                return Ok(())
            },
            C::Create(p)=>{
                if p.wait{return Err("tmux cannot defer an external command until pty.open; wait is native-only".into())}
                let parent=&model.node(p.parent).ok_or("the tmux parent ended")?.body;
                let pane=model.resolve(p.parent).filter(|id|model.node(*id).is_some_and(|n|matches!(n.body,Body::Pane(_)))).ok_or("the tmux destination has no active pane")?;
                let window=model.node(pane).and_then(|n|n.parent).ok_or("the tmux destination has no active window")?;
                let split=matches!(parent,Body::Pane(_)|Body::Window(_));
                let columns=p.axis.map(|a|a==api::MuxAxis::COLUMNS).unwrap_or_else(||model.node(pane).is_some_and(|n|matches!(&n.body,Body::Pane(p) if p.cols>p.rows)));
                let target=adapter.key(if split{pane}else{window}).ok_or("the native tmux destination is not known")?;
                let creation=creation.ok_or("the tmux creation identity is missing")?;
                let key=adapter.key(pane).ok_or("the native tmux pane is not known")?;
                if creation.pane.as_deref().is_some_and(|expected|expected!=key){return Err("the tmux destination changed before creation".into())}
                creation.pane=Some(key.into());
                let directory=p.directory.is_none()&&creation.directory.is_none();
                let defaults=p.command.is_none()&&creation.defaults.is_none();
                if directory||defaults{
                    let target=quote(key);
                    if directory{adapter.request(format!("display-message -p -t {target} '#{{pane_current_path}}'"),out);}
                    if defaults{for option in ["default-shell","default-command"]{adapter.request(format!("display-message -p -t {target} '#{{{option}}}'"),out);}}
                    creation.reading=true;return Ok(())
                }
                if !split{
                    let mut value=adapter.affinity(window).cloned().ok_or("the tmux destination group is not known")?;
                    if matches!(parent,Body::Backend(_)){value.group=group.ok_or("the new tmux group identity is missing")?.into();value.order=0;value.directory=Some(true);}
                    else{let Body::Session(session)=parent else{return Err("the tmux destination is not a session or backend".into())};value.name=session.name.clone();value.directory=Some(value.directory.unwrap_or(false));value.order=session.windows.iter().filter_map(|id|adapter.affinity(*id)).map(|a|a.order).max().unwrap_or(0)+1;}
                    value.creation=Some(creation.marker.clone());creation.affinity=Some(value);
                }
                let mut line=if split{format!("split-window -P -F '#{{pane_id}}' {} -t {}",if columns{"-h"}else{"-v"},quote(target))}else{format!("new-window -P -F '#{{pane_id}}' -a -t {}",quote(target))};
                let directory=p.directory.as_deref().map(|b|std::str::from_utf8(b).map_err(|_|"the tmux directory is not UTF-8")).transpose()?.or(creation.directory.as_deref()).ok_or("the tmux destination directory is not known")?;
                line.push_str(&format!(" -c {}",quote(&directory.replace('#',"##"))));
                line.push_str(&format!(" -e {}",quote(&format!("DISPATCH_TMUX_CREATION={}",creation.marker))));
                let command=&creation.command;
                let replaced=creation.defaults.as_ref().is_some_and(|(shell,default)|server_default(command.get_program(),shell,default));
                for (word,quoted) in launch(command,replaced)?{line.push(' ');line.push_str(&if quoted{quote(&word)}else{word});}
                adapter.request(line,out);return Ok(())
            },
            C::Rename(p)=>{
                if let Some(Body::Session(session))=model.node(p.node).map(|n|&n.body){
                    if p.name.is_empty()||p.name.len()>4096{return Err("invalid tmux group name".into())}
                    let commands=session.windows.iter().enumerate().map(|(order,id)|{
                        let key=adapter.key(*id).ok_or("the native tmux window is not known")?;
                        let affinity=adapter.affinity(*id).ok_or("the tmux group is not known")?;
                        Ok(Affinity{group:affinity.group.clone(),name:p.name.clone(),order:order as u64,directory:Some(false),creation:None}.option(key,true))
                    }).collect::<Result<Vec<_>,String>>()?;
                    for line in commands{adapter.request(line,out);}return Ok(())
                }
                Command::Rename{id:p.node,name:&p.name}
            },C::Resize(p)=>{
                if p.cols==0||p.rows==0||p.cols>10000||p.rows>10000{return Err("Invalid tmux terminal grid".into())}
                let node=model.node(p.node).ok_or("the tmux terminal ended")?;
                let pane=matches!(node.body,Body::Pane(_));
                let window=if pane{node.parent}else{matches!(node.body,Body::Window(_)).then_some(p.node)}.ok_or("the tmux window is not known")?;
                let Some(Body::Window(body))=model.node(window).map(|n|&n.body)else{return Err("the tmux window ended".into())};
                let current=body.layout.as_ref().map(|l|(l.cols,l.rows)).ok_or("the tmux window layout is not known")?;
                let size=if pane{
                    sizes.insert(p.node,(p.cols,p.rows));
                    fn measure(layout:&mux::Layout,model:&mux::Model,sizes:&BTreeMap<u16,(u16,u16)>)->Option<(u32,u32)>{
                        match &layout.cell {
                            mux::Cell::Pane(id)=>{let (cols,rows)=sizes.get(id)?;let Body::Pane(pane)=&model.node(*id)?.body else{return None};Some((u32::from(*cols)+u32::from(layout.cols.saturating_sub(pane.cols)),u32::from(*rows)+u32::from(layout.rows.saturating_sub(pane.rows))))},
                            mux::Cell::Split(axis,children)=>{let measured=children.iter().map(|l|measure(l,model,sizes)).collect::<Option<Vec<_>>>()?;let borders=measured.len().saturating_sub(1) as u32;Some(if *axis==mux::Axis::Columns{(measured.iter().map(|s|s.0).sum::<u32>()+borders,measured.iter().map(|s|s.1).max()?)}else{(measured.iter().map(|s|s.0).max()?,measured.iter().map(|s|s.1).sum::<u32>()+borders)})},
                        }
                    }
                    body.visible().and_then(|layout|layout.retain(&mut |id|adapter.key(id).is_none_or(|key|!hidden.contains(key)))).and_then(|layout|measure(&layout,model,sizes))
                }else{Some((u32::from(p.cols),u32::from(p.rows)))};
                if let Some((cols,rows))=size.filter(|s|s.0<=10000&&s.1<=10000){let size=(cols as u16,rows as u16);if available.get(&window).copied().unwrap_or(current)!=size{
                    let whole=model.node(window).and_then(|n|n.parent).and_then(|session|model.node(session)).and_then(|n|if let Body::Session(s)=&n.body{s.active}else{None}).and_then(|id|model.node(id)).and_then(|n|if let Body::Window(w)=&n.body{w.layout.as_ref().map(|l|(l.cols,l.rows))}else{None}).unwrap_or(current);
                    available.insert(window,size);
                    for command in grid_commands(steady,sized,whole,adapter.key(window).ok_or("the native tmux window is not known")?,size){adapter.request(command,out);}
                }}
                return Ok(())
            },
            C::Move(p)=>{
                if matches!(model.node(p.parent).map(|n|&n.body),Some(Body::Backend(_))){
                    let window=match model.node(p.node).map(|n|&n.body){Some(Body::Pane(_))=>model.node(p.node).and_then(|n|n.parent),Some(Body::Window(_))=>Some(p.node),_=>None}.ok_or("the tmux window is not known")?;
                    let key=adapter.key(window).ok_or("the tmux window identity is not known")?;
                    let name=p.name.clone().or_else(||adapter.affinity(window).map(|v|v.name.clone())).unwrap_or_else(||"tmux".into());
                    // A new space is named by its directory, the label its fallback (upstream place Workspace).
                    let value=Affinity{group:group.ok_or("the new tmux group identity is missing")?.into(),name,order:0,directory:Some(true),creation:None};
                    adapter.request(value.option(key,true),out);return Ok(())
                }
                let key=|id|adapter.key(id).map(str::to_owned).ok_or("the tmux move target is not known");
                let source=key(p.node)?;let parent=model.node(p.parent).ok_or("the tmux destination ended")?;
                let line=match model.node(p.node).map(|n|&n.body){
                    Some(Body::Window(_))=>{
                        let Body::Session(session)=&parent.body else{return Err("a tmux window must move into a session".into())};
                        let target=p.before.or_else(||session.windows.last().copied()).ok_or("the tmux session has no target window")?;
                        if !session.windows.contains(&target){return Err("the tmux placement target belongs to another session".into())}
                        if target==p.node{return Ok(())}
                        let affinity=adapter.affinity(target).cloned().ok_or("the tmux destination group is not known")?;
                        let mut windows=session.windows.iter().copied().filter(|id|*id!=p.node).collect::<Vec<_>>();
                        let at=p.before.and_then(|before|windows.iter().position(|id|*id==before)).unwrap_or(windows.len());windows.insert(at,p.node);
                        let commands=windows.into_iter().enumerate().map(|(order,id)|{let key=key(id)?;Ok(Affinity{order:order as u64,..affinity.clone()}.option(&key,true))}).collect::<Result<Vec<_>,String>>()?;
                        for command in commands{adapter.request(command,out);}return Ok(())
                    },
                    Some(Body::Pane(_))=>match &parent.body{
                        // A window of its own (upstream place Extract): tmux keeps split terminals in their window.
                        Body::Session(_)=>return Err("unsupported: Tmux keeps split terminals in their native window.".into()),
                        Body::Window(w)=>{
                            let target=p.before.or(w.active).ok_or("the tmux destination has no active pane")?;
                            if model.node(target).and_then(|n|n.parent)!=Some(p.parent){return Err("the tmux split target belongs to another window".into())}
                            if target==p.node{return Ok(())}
                            format!("join-pane -d -h {} -s {} -t {}",if p.before.is_some(){"-b"}else{""},quote(&source),quote(&key(target)?))
                        },_=>return Err("the tmux pane destination is not a window or session".into()),
                    },_=>return Err("this tmux node cannot be moved by this control client".into()),
                };adapter.request(line,out);return Ok(())
            },
            C::Zoom(p)=>{
                let Some(Body::Window(window))=model.node(p.window).map(|n|&n.body)else{return Err("the tmux window is not known".into())};
                let target=p.pane.or(window.active).ok_or("the tmux window has no active pane")?;
                if model.node(target).and_then(|n|n.parent)!=Some(p.window){return Err("the zoomed pane belongs to another window".into())}
                let target=quote(adapter.key(target).ok_or("the tmux pane is not known")?);
                // The server evaluates the flag; a second request sets the same state, never toggles it.
                let clear=format!("resize-pane -Z -t {target}");
                let mut line=format!("if-shell -F -t {target} '#{{window_zoomed_flag}}' {}",quote(&clear));
                if p.pane.is_some(){line.push_str(&format!(" ; select-pane -t {target} ; {clear}"));}
                adapter.request(line,out);return Ok(())
            },
            C::ResizeSplit(p)=>{adapter.request(Self::partition(adapter,model,p)?,out);return Ok(())},
            // One command whose control reply is exactly one (upstream prefix.rs FORWARDABLE), so the client stays in step: no
            // lists or blocks, and no control character (it would end the line and start another command, any command).
            // Its text is the server's own binding, read from the stream: none of a shell's command, substitution, pipe
            // or redirection characters either, so a line a shell reads instead of tmux (a stream another program
            // spelled over ssh) runs nothing.
            C::Command(p)=>{
                let words:Vec<&str>=p.text.split(' ').collect();
                if !FORWARDABLE.contains(&words[0])||p.text.chars().any(char::is_control)||words.iter().any(|w|*w=="{"||*w=="}"||w.ends_with(';'))
                    ||p.text.contains(['`',';','|','&','<','>','(',')','!','$']){return Err("unsupported: this tmux command cannot run from Dispatch".into())}
                adapter.request(p.text.clone(),out);return Ok(())
            },
            C::Focus(p)=>{let Some(id)=p.pane else{return Ok(())};Command::Focus(id)},C::Detach(p)=>Command::Detach(p.node),
            _=>return Err("this command does not address a tmux mutation".into()),
        };adapter.command(model,command,out).map_err(failure)
    }
    /// A plain mutation (upstream actions.rs `mutate`: focus, rename, resize, divider, zoom, move): written at once, in
    /// order, and answered by its own reply and a read after it, never by what that read shows (the app's last one wins).
    pub(super) fn plain(request:&api::command::Mux)->bool{use api::command::Mux as C;matches!(request,C::Focus(_)|C::Rename(_)|C::Resize(_)|C::ResizeSplit(_)|C::Zoom(_)|C::Move(_)|C::Command(_))}
    pub(super) fn partition(adapter:&mux::tmux::Tmux,model:&mux::Model,p:&api::MuxResizeSplitParams)->Result<String,String>{
        let Some(Body::Window(window))=model.node(p.window).map(|n|&n.body)else{return Err("the tmux window is not known".into())};
        let layout=window.layout.as_ref().ok_or("the tmux layout is not known")?;
        let sizes=layout.partition(p.divider,p.ratio).ok_or("the tmux divider or ratio is invalid")?.into_iter().map(|(id,x,y)|(id,(x,y))).collect::<BTreeMap<_,_>>();
        fn size(l:&mux::Layout,sizes:&BTreeMap<u16,(u16,u16)>)->(u16,u16){match &l.cell{
            mux::Cell::Pane(id)=>sizes.get(id).copied().unwrap_or((l.cols,l.rows)),
            mux::Cell::Split(axis,children)=>{
                let values=children.iter().map(|c|size(c,sizes)).collect::<Vec<_>>();
                if *axis==mux::Axis::Columns{(values.iter().map(|v|v.0).sum::<u16>()+children.len() as u16-1,values.iter().map(|v|v.1).max().unwrap_or(0))}
                else{(values.iter().map(|v|v.0).max().unwrap_or(0),values.iter().map(|v|v.1).sum::<u16>()+children.len() as u16-1)}
            },
        }}
        fn render(l:&mux::Layout,x:u16,y:u16,sizes:&BTreeMap<u16,(u16,u16)>,adapter:&mux::tmux::Tmux)->Result<String,String>{
            let (cols,rows)=size(l,sizes);let mut text=format!("{cols}x{rows},{x},{y}");
            match &l.cell{
                mux::Cell::Pane(id)=>{let number=adapter.key(*id).and_then(|s|s.strip_prefix('%')).and_then(|s|s.parse::<u32>().ok()).ok_or("the tmux layout pane identity is missing")?;text.push_str(&format!(",{number}"));},
                mux::Cell::Split(axis,children)=>{
                    text.push(if *axis==mux::Axis::Columns{'{'}else{'['});let (mut x,mut y)=(x,y);
                    for (i,child) in children.iter().enumerate(){if i!=0{text.push(',');}text.push_str(&render(child,x,y,sizes,adapter)?);let (cols,rows)=size(child,sizes);if *axis==mux::Axis::Columns{x=x.saturating_add(cols).saturating_add(1)}else{y=y.saturating_add(rows).saturating_add(1)}}
                    text.push(if *axis==mux::Axis::Columns{'}'}else{']'});
                },
            }Ok(text)
        }
        if size(layout,&sizes)!=(layout.cols,layout.rows){return Err("the resized tmux layout does not fit its window".into())}
        let text=render(layout,layout.x,layout.y,&sizes,adapter)?;
        let checksum=text.bytes().fold(0u16,|sum,byte|sum.rotate_right(1).wrapping_add(byte.into()));
        Ok(format!("select-layout -t {} {}",quote(adapter.key(p.window).ok_or("the tmux window identity is missing")?),quote(&format!("{checksum:04x},{text}"))))
    }
}
