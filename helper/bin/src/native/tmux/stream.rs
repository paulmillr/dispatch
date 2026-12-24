//! A terminal's output read for tmux: the control stream a DCS claims from it, its lines fed to that client's source,
//! and what is not (any more) a control stream given back as the terminal's own output.
use super::*;

/// Control clients a helper follows at most (each typed attach is one until a later one of the same server adopts it):
/// past this, another stream stays its terminal's output.
const SOURCES:usize=1024;

impl Tmux {
    /// A cut DCS header waits, but ordinary terminal output is returned immediately.
    pub fn input(&mut self,origin:u16,bytes:&[u8],model:&mut mux::Model,panes:&mut BTreeMap<u16,Pane>)->Result<Vec<u8>,String>{
        let mut bytes=bytes.to_vec();let mut plain=Vec::new();
        for _ in 0..{
            if let Some(&stream)=self.carriers.get(&origin)&&let Some(source)=self.sources.get_mut(&stream){
                if source.active&&source.channel.is_none(){
                    // Bytes that are not this client's stream any more end it and are read again as its terminal's (upstream refuses them).
                    match Self::receive(stream,source,&bytes,self.tape.as_ref().expect("initialized tmux"),model,panes){
                        Ok(tail)=>if let Some(restart)=source.restart.take(){bytes=restart;}else if !source.active{bytes=tail;}else{plain.extend(tail);return Ok(plain)},
                        Err(why)=>source.end(why),
                    }
                }else if let Some(tail)=&mut source.trailer{
                    tail.extend_from_slice(&bytes);
                    if let Some(at)=tail.windows(2).position(|v|v==b"\x1b\\"){bytes=tail[at+2..].to_vec();source.trailer=None;}
                    else{if tail.len()>1{tail.drain(..tail.len()-1);}return Ok(plain)}
                }
            }
            if let Some(mut held)=self.partial.remove(&origin){held.extend_from_slice(&bytes);bytes=held;}
            let mut marker=None;let mut cut=None;
            for at in 0..bytes.len(){
                if bytes[at]!=27{continue}let tail=&bytes[at..];
                if tail.len()==1{cut=Some(at);break}
                if tail[1]!=b'P'{continue}
                let digits=tail[2..].iter().take_while(|b|b.is_ascii_digit()).count();
                if digits>0&&tail.get(2+digits)==Some(&b'p'){marker=Some(at);break}
                if tail.len()==2+digits&&tail.len()<32{cut=Some(at);break}
            }
            let Some(at)=marker else{if let Some(at)=cut{self.partial.insert(origin,bytes.split_off(at));}plain.extend(bytes);return Ok(plain)};
            plain.extend_from_slice(&bytes[..at]);bytes.drain(..at);
            if let Some(end)=bytes.windows(2).position(|bytes|bytes==b"\x1b\\"){bytes.drain(..end+2);continue}
            // Refused (upstream's unclaimed mux): the terminal's plain output, as the app's Surface.plain read it.
            if !self.taking()||self.refusing.contains(&origin)||self.sources.len()>=SOURCES{plain.extend(bytes);return Ok(plain)}
            let fresh=!self.sources.contains_key(&u64::from(origin));
            let stream=if fresh{u64::from(origin)}else{
                u64::from(u16::MAX).checked_add(self.next.checked_add(1).ok_or("tmux stream identity exhausted")?).ok_or("tmux stream identity exhausted")?
            };
            // Terminal output is anyone's: a stream is claimed only while its terminal's foreground job reads for a tmux
            // client or a known transport, and so never types commands into a shell. A refused one stays plain output.
            let controller=match Self::controller(self.tape.as_ref().expect("initialized tmux"),&format!("native/tmux/{stream}/controller"),Some(origin),panes){
                Ok(controller)=>controller,
                Err(why)=>{note!("dispatch-helper: a tmux control stream was refused: {why}");self.refusing.insert(origin);plain.extend(bytes);return Ok(plain)},
            };
            if !fresh{self.next+=1;}
            let backend=model.backend(&format!("tmux:pty:{stream}"),mux::Backend{kind:"tmux".into(),label:"tmux".into(),external:true,..Default::default()});
            let default=self.uuid()?;let mut source=Source::new(backend,default,Some(origin));source.controller=Some(controller);
            if self.native_window_labels { source.adapter.native_window_labels(); }
            plain.extend(Self::receive(stream,&mut source,&bytes,self.tape.as_ref().expect("initialized tmux"),model,panes)?);
            self.sources.insert(stream,source);self.carriers.insert(origin,stream);return Ok(plain)
        }unreachable!()
    }
    pub(super) fn receive(origin:u64,source:&mut Source,bytes:&[u8],tape:&crate::tape::Tape,model:&mut mux::Model,panes:&mut BTreeMap<u16,Pane>)->Result<Vec<u8>,String>{
        let mut completed=Vec::new();let end=bytes.windows(2).position(|v|v==b"\x1b\\");
        let plain=end.map_or_else(Vec::new,|at|bytes[at+2..].to_vec());
        let control=&bytes[..end.unwrap_or(bytes.len())];
        let cut=control.last()==Some(&27);let control=if cut{&control[..control.len()-1]}else{control};
        source.lines.feed(control,|line|completed.push(line.map(<[u8]>::to_vec)));
        let mut outgoing=Vec::new();
        let mut completed=completed.into_iter();
        for _ in 0..{
            let Some(line)=completed.next()else{break};let line=line.map_err(failure)?;
            if source.adapter.starts(&line){
                if source.started{
                    source.end("a new tmux control stream started".into());
                    let mut restart=line;restart.push(b'\n');
                    for line in completed{restart.extend(line.map_err(failure)?);restart.push(b'\n');}
                    restart.extend(source.lines.take());if cut{restart.push(27)}
                    if end.is_some(){restart.extend_from_slice(b"\x1b\\");restart.extend(&plain);}
                    source.restart=Some(restart);return Ok(Vec::new())
                }source.started=true;
            }
            source.adapter.steering(source.pending.iter().any(|pending|pending.line != 0));
            let notification=!source.adapter.replying();
            let receipts=source.adapter.observed(model,&line,&mut outgoing).map_err(failure)?;
            if notification&&line.strip_suffix(b"\r").unwrap_or(&line)==b"%sessions-changed"{source.sessions_changed=true;}
            if notification&&line.starts_with(b"%exit"){source.active=false;source.ended=true;source.trailer=Some(Vec::new());}
            source.capture.output(model,panes)?;
            // A buffer read back by its name only when the name is inert in a command line (`plain`): no other stream
            // text goes into one. Some at a time, however many changes a stream claims.
            if notification&&let Some(name)=line.strip_prefix(b"%paste-buffer-changed ").and_then(|v|std::str::from_utf8(v).ok())
                .map(|name|name.trim_end_matches('\r')).filter(|name|self::plain(name))
                .filter(|_|source.clipboard.len()<16){
                let name=name.to_owned();
                source.adapter.request("list-buffers -F '#{buffer_size} #{buffer_name}'".into(),&mut outgoing);
                source.clipboard.insert(source.adapter.sequence(),Clipboard::Size(name));
            }
            for (serial,result) in receipts{
                if source.capture.asked(serial,&result){continue}
                if let Some(copy)=source.clipboard.remove(&serial)&&let Ok(bytes)=&result{
                    match copy{
                        Clipboard::Size(name)=>{
                            let size=std::str::from_utf8(bytes).ok().and_then(|text|text.lines().find_map(|row|{let (size,key)=row.split_once(' ')?;(key==name).then(||size.parse::<usize>().ok()).flatten()}));
                            if size.is_some_and(|n|n<=8*1024*1024){source.adapter.request(format!("show-buffer -b {}",quote(&name)),&mut outgoing);source.clipboard.insert(source.adapter.sequence(),Clipboard::Read);}
                        },
                        Clipboard::Read=>{if bytes.len()<=8*1024*1024{source.copies.push_back(bytes.clone());}},
                    }
                }
                if serial==source.probe&&source.endpoint.is_none(){if let Ok(bytes)=&result{
                    let path=String::from_utf8_lossy(bytes).trim_end_matches(['\r','\n']).to_owned();
                    if let Some(process)=model.nodes().keys().find_map(|id|source.adapter.process(*id))
                        &&let Some(controller)=source.controller.as_ref().filter(|c|c.members.iter().any(|p|p.process.pid==process.client)){
                        let local=(||->std::io::Result<_>{
                            let owner=source.carrier.and_then(|id|panes.get(&id)).and_then(|p|p.pid()).ok_or(std::io::ErrorKind::NotFound)?;
                            let observed=crate::process::observed::Observed::new(tape.clone(),format!("native/tmux/{origin}/endpoint"));
                            let server=observed.sample(process.server)?;let client=observed.controller(controller.process.uid,&server,owner,process.client,None)?;
                            if !controller.members.contains(&client){return Err(std::io::ErrorKind::PermissionDenied.into())}
                            endpoint::Endpoint::bind(tape,&format!("native/tmux/{origin}/endpoint"),path.clone(),process.server)
                        })();source.endpoint=local.ok();
                    }
                    source.socket=Some(path);
                    if source.endpoint.is_some(){source.identified=true;}
                    else{source.adapter.request("display-message -p '#{start_time}'".into(),&mut outgoing);source.identifying=source.adapter.sequence();}
                }else{source.identified=true;}}
                if serial==source.identifying{
                    source.identified=true;
                    if let Ok(bytes)=&result&&let Ok(stamp)=std::str::from_utf8(bytes){
                        let stamp=stamp.trim_end_matches(['\r','\n']);
                        if !stamp.is_empty()&&stamp.bytes().all(|v|v.is_ascii_digit())&&let Some(tuple)=model.nodes().keys().find_map(|id|source.adapter.process(*id))&&let Some(session)=source.adapter.native_session()&&let Some(socket)=&source.socket{source.identity=Some(format!("relay:{}|{stamp}|{socket}|{session}",tuple.server));}
                    }
                }
                if serial==source.recovering{source.recovered=result.as_ref().ok().cloned();}
                // A reply is the request's whose commands hold it, the innermost: a plain mutation written while an earlier
                // request waited for its reply sits inside that request's commands. A plain mutation's last reply asks at
                // once for the read that publishes it (upstream actions.rs mutate): from here an end is no longer its result.
                match (source.pending.iter_mut().filter(|p|serial>p.start&&serial<=p.line).max_by_key(|p|p.start),&result){
                    (Some(pending),Ok(bytes)) if !pending.snapshot=>{
                        pending.reply.push(bytes.clone());
                        if Self::plain(&pending.request)&&pending.error.is_none()&&source.adapter.completed(pending.line){source.adapter.refresh(&mut outgoing);pending.snapshot=true;}
                    },
                    (Some(pending),Err(reason))=>pending.error=Some(String::from_utf8_lossy(reason).into_owned()),_=>{},
                }
                if result.is_err(){if source.sized{source.available.clear();source.sized=false;}for (start,end,_,_,failed) in &mut source.writes{if serial>*start&&serial<=*end{*failed=true}}}
                source.capture.reply(serial,result,model,panes)?;
            }
        }
        if end.is_some(){source.trailer=None;}else if cut{source.trailer=Some(vec![27]);}
        if source.active{Self::write(origin,source,outgoing,panes)?;}Ok(plain)
    }
}

/// A buffer name `show-buffer -b` may carry (in `quote`'s double quotes): printable ASCII, at most 64 bytes, none of
/// what is live inside double quotes to tmux's parser (`\`, `"`, `$`) or to a shell that reads the line instead (a
/// forged stream behind ssh, mosh or the viewer: sh's `` ` ``, csh's `!` too); control characters never. A space, `#`
/// (tmux expands no format in a buffer name), `'` and `;` are text there. tmux's own names are `bufferN`; a user's may
/// hold a space (`claude copy`).
pub(super) fn plain(name:&str)->bool{
    (1..=64).contains(&name.len())&&name.bytes().all(|b|(0x20..0x7f).contains(&b)&&!matches!(b,b'\\'|b'"'|b'$'|b'`'|b'!'))
}

#[cfg(test)]
#[path="stream.test.rs"]
mod tests;
