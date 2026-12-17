//! Native family policies recovered from OUR57d settings/install implementations.
//! JSON is external agent configuration; generated Chat edits remain binary values.
use super::worker::{self, File};
use messages::api;
use codegen::json::Json;
use std::{io, path::Path};

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData,"Invalid agent installation configuration; existing files were preserved") }

pub(super) fn plan(effects:&worker::Effects,directory:&Path, command:&str, params:&api::ChatSetupParams, remote:bool) -> io::Result<(Vec<File>,api::ChatSetup)> {
    if params.harness=="pi" {return pi(effects,directory,params.enabled)}
    let file=effects.read(directory.join(if params.harness!="claude" {"hooks.json"} else {"settings.json"}),false)?;
    let (after,installed)=if params.harness=="codex" {
        let (after,opted)=match super::super::codex::install::plan(file.bytes.as_deref(),command) {
            Ok(plan)=>plan, Err(error) if params.enabled==Some(true)=>return Err(error), Err(_)=>return Ok((Vec::new(),api::ChatSetup {trust:Some("/hooks".into()),..Default::default()})),
        };
        let installed=after.is_none() || opted;
        (if params.enabled==Some(false) {None} else {after},installed)
    } else if params.harness=="agy" {
        agy(file.bytes.as_deref(),command,params.enabled)?
    } else {
        claude(file.bytes.as_deref(),command,params.enabled,remote)?
    };
    let edits=after.filter(|bytes|Some(bytes.as_slice())!=file.bytes.as_deref()).map(|after| api::ChatEdit {
        path:path(&file.path),before:file.bytes.clone(),after:Some(after),backup:None,
    }).into_iter().collect::<Vec<_>>();
    let result=api::ChatSetup { installed, restart:(params.harness=="codex" || params.enabled.is_some()) && !edits.is_empty(),
        trust:(params.harness=="codex").then(||"/hooks".into()),edits,..Default::default() };
    Ok((if result.edits.is_empty(){Vec::new()}else{vec![file]},result))
}

fn path(path:&Path)->Vec<u8> { use std::os::unix::ffi::OsStrExt;path.as_os_str().as_bytes().to_vec() }

fn unique(value:&Json)->bool {
    match value {
        Json::Object(fields)=>{
            let mut seen=std::collections::BTreeSet::new();
            fields.iter().all(|(key,value)|seen.insert(key)&&unique(value))
        }
        Json::List(values)=>values.iter().all(unique), _=>true,
    }
}

fn agy(before:Option<&[u8]>,command:&str,enabled:Option<bool>)->io::Result<(Option<Vec<u8>>,bool)> {
    let mut doc=Json::parse(std::str::from_utf8(before.unwrap_or(b"{}")).map_err(|_|invalid())?).map_err(|_|invalid())?;
    if !unique(&doc) {return Err(invalid())}
    let Json::Object(fields)=&mut doc else {return Err(invalid())};
    let hook=Json::Object(["SessionStart","PreInvocation","Stop"].into_iter().map(|event| {
        (event.into(),Json::List(vec![Json::Object(vec![
            ("type".into(),Json::Text("command".into())),("command".into(),Json::Text(command.into())),("timeout".into(),Json::Number(5)),
        ])]))
    }).collect());
    let current=fields.iter().find(|(name,_)|name=="dispatch");
    let installed=current.is_some_and(|(_,value)|value.write_pretty(false)==hook.write_pretty(false));
    if enabled.is_none()||enabled==Some(true)&&installed||enabled==Some(false)&&current.is_none() {
        return Ok((None,installed))
    }
    fields.retain(|(name,_)|name!="dispatch");
    if enabled==Some(true){fields.push(("dispatch".into(),hook));}
    Ok((Some(doc.write_pretty(false).into_bytes()),enabled==Some(true)))
}

fn claude(before:Option<&[u8]>,command:&str,enabled:Option<bool>,remote:bool)->io::Result<(Option<Vec<u8>>,bool)> {
    let mut doc=match before {
        Some(bytes)=>Json::parse(std::str::from_utf8(bytes).map_err(|_|invalid())?).map_err(|_|invalid())?,
        None=>Json::Object(Vec::new()),
    };
    if !unique(&doc) {return Err(invalid())}
    let Json::Object(fields)=&mut doc else {return Err(invalid())};
    let mut hooks=match fields.iter().find(|(key,_)|key=="hooks") {
        None=>Vec::new(),Some((_,Json::Object(hooks)))=>hooks.clone(),_=>return Err(invalid()),
    };
    let ours=|handler:&Json|handler.get("type").and_then(Json::text)==Some("command") && handler.get("command").and_then(Json::text)==Some(command);
    for (_,groups) in &hooks {
        for group in groups.list().ok_or_else(invalid)? {
            if !matches!(group,Json::Object(_)) || group.get("matcher").is_some_and(|v|!matches!(v,Json::Null|Json::Text(_))) {return Err(invalid())}
            for handler in group.get("hooks").and_then(Json::list).ok_or_else(invalid)? {
                let kind=handler.get("type").and_then(Json::text).filter(|v|!v.is_empty()).ok_or_else(invalid)?;
                if kind=="command" && handler.get("command").and_then(Json::text).is_none()
                    || handler.get("timeout").is_some_and(|v|!matches!(v,Json::Null) && !v.number().is_some_and(|n|n>0))
                    || handler.get("async").is_some_and(|v|!matches!(v,Json::Bool(_))) {return Err(invalid())}
            }
        }
    }
    let events=[("PermissionRequest",None,60),("PreToolUse",Some("AskUserQuestion"),190),
        ("SessionStart",None,3),("SessionEnd",None,3),("UserPromptSubmit",None,3),("PostToolUse",None,3),
        ("SubagentStart",None,3),("SubagentStop",None,3),("Stop",None,3)];
    let hooked=|event:&str,matcher:Option<&str>|hooks.iter().find(|(name,_)|name==event)
        .and_then(|(_,groups)|groups.list()).is_some_and(|groups|groups.iter().any(|group| {
            let matches=match matcher {Some(matcher)=>group.get("matcher").and_then(Json::text)==Some(matcher),
                None=>group.get("matcher").is_none_or(|v|matches!(v,Json::Null))};
            matches && group.get("hooks").and_then(Json::list).is_some_and(|rows|rows.iter().any(|row|
                ours(row) && row.get("async").is_none_or(|v|matches!(v,Json::Bool(false)))))
        }));
    let missing=events.into_iter().filter(|(event,matcher,_)|!hooked(event,*matcher)).collect::<Vec<_>>();
    let installed=missing.is_empty();
    if remote && enabled==Some(false) || enabled!=Some(false) && missing.is_empty()
        || enabled==Some(false) && before.is_none() {return Ok((None,installed))}
    if !remote {
        // Native local disable removes only this exact command; every unrelated handler survives.
        for (_,groups) in &mut hooks {
            let Json::List(groups)=groups else {return Err(invalid())};
            groups.retain_mut(|group| {
                let Json::Object(fields)=group else {return false};
                let (_,Json::List(rows))=fields.iter_mut().find(|(key,_)|key=="hooks").unwrap() else {unreachable!()};
                let count=rows.len();rows.retain(|row|!ours(row));
                count==rows.len() || !rows.is_empty()
            });
        }
    }
    if !remote { hooks.retain(|(event,groups)| !groups.list().is_some_and(|g|g.is_empty()) || !matches!(event.as_str(),"PreToolUse"|"SessionStart"|"SessionEnd"|"UserPromptSubmit"|"PostToolUse"|"SubagentStart"|"SubagentStop"|"Stop")); }
    if enabled!=Some(false) {
        for (event,matcher,timeout) in events.into_iter().filter(|event|!remote || missing.contains(event)) {
            let mut group=vec![("hooks".into(),Json::List(vec![Json::Object(vec![
                ("type".into(),Json::Text("command".into())),("command".into(),Json::Text(command.into())),("timeout".into(),Json::Number(timeout)),
            ])]))];
            if let Some(matcher)=matcher {group.push(("matcher".into(),Json::Text(matcher.into())))}
            if let Some((_,Json::List(groups)))=hooks.iter_mut().find(|(name,_)|name==event) {groups.push(Json::Object(group));}
            else {hooks.push((event.into(),Json::List(vec![Json::Object(group)])));}
        }
    }
    fields.retain(|(name,_)|name!="hooks");fields.push(("hooks".into(),Json::Object(hooks)));
    fn sorted(value:&mut Json) {match value {Json::Object(fields)=>{fields.sort_by(|a,b|a.0.cmp(&b.0));for (_,v) in fields {sorted(v)}},Json::List(rows)=>for v in rows {sorted(v)},_=>{}}}
    if remote {sorted(&mut doc)}
    let mut bytes=if remote {doc.write()} else {doc.write_pretty(false)}.into_bytes();
    if remote {bytes.push(b'\n')}
    if bytes.len()>1_048_576 {return Err(invalid())}
    Ok((Some(bytes),installed))
}

/// Why a folder on the way to Pi's extension would let another account change what Pi loads, or None (0.1.9 a20847a97
/// harnesses/pi install.rs). Pi loads every file in its `extensions` folder, so each folder from `/` down to it (and to
/// the receipt's) must be this account's or root's and not writable by group or others, as OpenSSH's StrictModes asks
/// of `~/.ssh`. A root-owned sticky folder (`/tmp`) passes. A link on the way must be this account's or root's; where
/// it leads is checked as a folder of its own.
pub(super) fn folder(path:&Path,uid:u64,kind:&str,owner:u64,mode:u64)->Option<String> {
    if owner!=uid&&owner!=0 {return Some("belongs to another account, which could change what Pi loads.".into())}
    match kind {
        "symlink"=>None,
        "directory" if mode&0o022==0||(owner==0&&mode&0o1000!=0)=>None,
        "directory"=>Some(format!("is writable by its group or others (mode {:03o}), so other accounts could change what Pi loads. Run chmod go-w {} and install again.",mode&0o777,quoted(path))),
        _=>Some("is not a folder.".into()),
    }
}
/// A path as the shell takes it, for the command a message suggests.
fn quoted(path:&Path)->String { format!("'{}'",path.display().to_string().replace('\'',"'\\''")) }
fn refused(path:&Path,why:&str)->io::Error { io::Error::new(io::ErrorKind::PermissionDenied,format!("{} {why} Nothing was changed.",path.display())) }

/// A Pi folder that is a link, as dotfiles make them, is followed when the link and the folder it leads to are this
/// account's: every later step uses the folder it leads to. Anything else that is not this account's folder is refused.
fn follow(effects:&worker::Effects,path:&Path)->io::Result<std::path::PathBuf> {
    let uid=u64::from(effects.uid);
    match effects.lstat(path)? {
        None=>Ok(path.to_owned()),
        Some((kind,owner,_)) if kind=="directory"&&owner==uid=>Ok(path.to_owned()),
        Some((kind,owner,_)) if kind=="symlink"&&owner==uid=>{
            let Some(real)=effects.realpath(path)? else {return Err(refused(path,"links to a folder that doesn't exist."))};
            match effects.lstat(&real)? {
                Some((kind,owner,_)) if kind=="directory"&&owner==uid=>Ok(real),
                Some((kind,_,_)) if kind!="directory"=>Err(refused(path,&format!("links to {}, which is not a folder.",real.display()))),
                Some(_)=>Err(refused(path,&format!("links to {}, which belongs to another account.",real.display()))),
                None=>Err(refused(path,"links to a folder that doesn't exist.")),
            }
        }
        Some((kind,_,_)) if kind=="symlink"=>Err(refused(path,"is a link that belongs to another account.")),
        Some(_)=>Err(invalid()),
    }
}

/// Before an install writes: every folder on the way to the extension's and the receipt's folders, as Pi names them
/// and as they resolve (the deepest existing part's real path), passes `folder`, a folder before those inside it.
fn secure(effects:&worker::Effects,targets:&[std::path::PathBuf])->io::Result<()> {
    let mut folders=std::collections::BTreeSet::new();
    for target in targets {
        folders.extend(target.ancestors().map(Path::to_path_buf));
        let mut part=Some(target.as_path());
        while let Some(path)=part {
            if let Some(real)=effects.realpath(path)? {folders.extend(real.ancestors().map(Path::to_path_buf));break}
            part=path.parent().filter(|parent|!parent.as_os_str().is_empty());
        }
    }
    for path in folders {
        if let Some((kind,owner,mode))=effects.lstat(&path)? && let Some(why)=folder(&path,effects.uid.into(),&kind,owner,mode) {
            return Err(refused(&path,&why));
        }
    }
    Ok(())
}

fn pi(effects:&worker::Effects,directory:&Path,enabled:Option<bool>)->io::Result<(Vec<File>,api::ChatSetup)> {
    let root=follow(effects,directory)?;
    let (extensions,dispatch)=(follow(effects,&root.join("extensions"))?,follow(effects,&root.join("dispatch"))?);
    if enabled==Some(true) {secure(effects,&[directory.join("extensions"),directory.join("dispatch"),extensions.clone(),dispatch.clone()])?}
    // The receipt names the extension as Pi does, through any linked folder.
    let named=directory.join("extensions/dispatch-chat.js");
    let mut script=effects.read(extensions.join("dispatch-chat.js"),true)?;
    let mut receipt=effects.read(dispatch.join("pi-chat-installation.json"),true)?;
    if script.bytes.as_deref().is_some_and(|bytes|!super::super::pi::installed(bytes,receipt.bytes.as_deref())) {return Err(invalid())}
    if let Some(bytes)=&receipt.bytes {
        let doc=Json::parse(std::str::from_utf8(bytes).map_err(|_|invalid())?).map_err(|_|invalid())?;
        if !unique(&doc) || doc.get("schema").and_then(Json::number)!=Some(1)
            || doc.get("owner").and_then(Json::text)!=Some("Dispatch Pi chat extension")
            || doc.get("path").and_then(Json::text).is_none_or(|path| {
                if Some(path)==script.path.to_str()||Some(path)==named.to_str(){return false}
                let Ok(Some((current,_)))=effects.stat(Path::new(path)) else {return true};
                match script.expected {super::super::write::Expected::Same(g)=>current!=g,_=>true}
            })
            || doc.get("sha256").and_then(Json::text).is_none_or(|s|s.len()!=64||!s.bytes().all(|b|b.is_ascii_hexdigit())) {return Err(invalid())}
    }
    let after=(enabled!=Some(false)).then(||super::super::pi::SCRIPT.to_vec());
    let metadata=after.as_ref().map(|bytes| {
        let hash=messages::sha256::hash(bytes).iter().map(|byte|format!("{byte:02x}")).collect::<String>();
        Json::Object(vec![("schema".into(),Json::Number(1)),("owner".into(),Json::Text("Dispatch Pi chat extension".into())),
            ("path".into(),Json::Text(named.to_string_lossy().into_owned())),("sha256".into(),Json::Text(hash))]).write().into_bytes()
    });
    // Dispatch's own extension and receipt, verified above, that group or others can write get a safe mode back before
    // anything is written; an audit says an install would change them (`restart`), so the app installs again at launch.
    let loose=[&script,&receipt].iter().any(|file|file.bytes.is_some()&&file.mode&0o022!=0);
    if enabled==Some(true) {
        if script.bytes.is_some()&&script.mode&0o022!=0 {script=effects.repair(&script)?}
        if receipt.bytes.is_some()&&receipt.mode&0o022!=0 {receipt=effects.repair(&receipt)?}
    }
    let installed=script.bytes.is_some();
    // 0.1.9 pi/install.rs:549-557: a receipt-only edit does not make Pi reload its extension.
    let restart=script.bytes!=after||enabled.is_none()&&loose;
    let edits=[(&script,after),(&receipt,metadata)].into_iter().map(|(file,after)|api::ChatEdit {
        path:path(&file.path),before:file.bytes.clone(),after,backup:None,
    }).collect::<Vec<_>>();
    Ok((vec![script,receipt],api::ChatSetup {installed,optional:true,reload:Some("/reload".into()),
        restart,edits,..Default::default()}))
}


/// A typed launch's answer once its integration's setup ended (0.1.9 helper/core/src/helper/installation.rs:8-12 `failed`):
/// an agent that needs its integration does not start, and its terminal says why; one that runs without it (Pi: 0.1.9
/// helper/harnesses/pi/src/harness.rs:636 `optional`) starts as it would without Dispatch.
pub(crate) fn launched(harness:&str,outcome:api::Outcome)->api::Outcome {
    match outcome {
        api::Outcome::Error(_) if harness=="pi"=>api::Outcome::Ok(api::ChatSetup::default().encoded()),
        outcome=>outcome,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agy_hooks_preserve_other_entries_and_audit_without_writing() {
        let before=br#"{"other":{"unrelated":true}}"#;
        let (after,installed)=agy(Some(before),"fixture hook agy",Some(true)).unwrap();
        assert!(installed);
        let installed=after.unwrap();
        for enabled in [None,Some(true)] {
            assert_eq!(agy(Some(&installed),"fixture hook agy",enabled).unwrap(),(None,true));
        }
        let doc=Json::parse(std::str::from_utf8(&installed).unwrap()).unwrap();
        for event in ["SessionStart","PreInvocation","Stop"] {
            let handler=&doc.get("dispatch").unwrap().get(event).unwrap().list().unwrap()[0];
            assert_eq!(handler.get("timeout").unwrap().number(),Some(5));
        }
        let (after,installed)=agy(Some(&installed),"fixture hook agy",Some(false)).unwrap();
        assert!(!installed);
        assert_eq!(Json::parse(std::str::from_utf8(&after.unwrap()).unwrap()).unwrap().write().as_bytes(),before);
        assert_eq!(agy(None,"fixture hook agy",Some(false)).unwrap(),(None,false));
        assert!(agy(Some(br#"{"other":1,"other":2}"#),"fixture",Some(true)).is_err());
    }

    const SAM: u64 = 501;
    fn check(kind: &str, owner: u64, mode: u64) -> Option<String> { folder(Path::new("/home/sam/.pi"), SAM, kind, owner, mode) }

    /// 0.1.9 helper/core/src/helper/installation.test.rs:82.
    #[test]
    fn only_an_integration_the_agent_needs_stops_its_launch() {
        let error = || api::Outcome::Error("Pi's agent folder is writable by others".into());
        assert!(matches!(launched("pi", error()), api::Outcome::Ok(_)), "Pi runs without its bridge");
        assert!(matches!(launched("claude", error()), api::Outcome::Error(_)));
        assert!(matches!(launched("codex", error()), api::Outcome::Error(_)));
        assert!(matches!(launched("pi", api::Outcome::Ok(Vec::new())), api::Outcome::Ok(_)));
    }

    /// A folder on the way to Pi's extension passes when only its owner (this account or root) can change it.
    #[test]
    fn private_folders_of_the_account_or_root_pass() {
        assert_eq!(check("directory", SAM, 0o40700), None);
        assert_eq!(check("directory", SAM, 0o40755), None);
        assert_eq!(check("directory", 0, 0o40755), None, "/, /Users, /home");
        assert_eq!(check("directory", SAM, 0o40750), None, "readable by the group is fine");
    }

    /// Group or others' write lets them rename what Pi loads: refused with the mode and the command that fixes it,
    /// except in a root-owned sticky folder (`/tmp`).
    #[test]
    fn folders_others_can_write_are_refused_unless_root_and_sticky() {
        let why = check("directory", SAM, 0o40775).unwrap();
        assert!(why.starts_with("is writable by its group or others (mode 775)"), "{why}");
        assert!(why.contains("Run chmod go-w '/home/sam/.pi' and install again."), "{why}");
        assert!(check("directory", SAM, 0o40757).is_some(), "others' write");
        assert!(check("directory", 0, 0o40777).is_some(), "root's, not sticky");
        assert_eq!(check("directory", 0, 0o41777), None, "/tmp");
        assert!(check("directory", SAM, 0o41777).is_some(), "sticky, but the owner is not root");
    }

    /// Another account's folder or link is refused whatever its mode; a link of the account's or root's passes;
    /// anything else on the way is not a folder.
    #[test]
    fn other_owners_links_and_files() {
        assert!(check("directory", 502, 0o40700).unwrap().starts_with("belongs to another account"));
        assert!(check("symlink", 502, 0o120777).unwrap().starts_with("belongs to another account"));
        assert_eq!(check("symlink", SAM, 0o120777), None);
        assert_eq!(check("symlink", 0, 0o120755), None, "/tmp on macOS");
        assert_eq!(check("file", SAM, 0o100644).as_deref(), Some("is not a folder."));
    }

    /// A path in a suggested command survives the shell, quotes included.
    #[test]
    fn suggested_commands_quote_their_path() {
        assert_eq!(quoted(Path::new("/home/sam/it's")), "'/home/sam/it'\\''s'");
    }
    #[test]
    fn a_partial_claude_install_is_not_complete() {
        let before = br#"{"hooks":{"PermissionRequest":[{"hooks":[{"type":"command","command":"fixture-hook"}]}]}}"#;
        let (after, installed) = claude(Some(before), "fixture-hook", None, false).unwrap();
        assert!(!installed);
        let after = after.unwrap();
        let (next, installed) = claude(Some(&after), "fixture-hook", None, false).unwrap();
        assert!(installed);
        assert!(next.is_none());
    }
}
