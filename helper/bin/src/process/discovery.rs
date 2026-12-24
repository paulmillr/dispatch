//! One raw foreground-process sampler; backend-specific invocation and endpoint policies follow verification.
pub(crate) mod worker;
use super::{self as process,Snapshot};
use crate::value::{self,View};
use messages::api;
use std::{collections::{BTreeMap,VecDeque},io,os::unix::ffi::OsStringExt,path::PathBuf,sync::atomic::{AtomicBool,Ordering}};

pub(crate) struct Found {
    pub pane:u16,
    pub owner:api::SshProcess,
    pub process:api::SshProcess,
    pub arguments:Vec<String>,
    pub directory:PathBuf,
    pub environment:BTreeMap<String,String>,
    pub chain:Vec<Snapshot>,
}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
fn field<'a>(value:View<'a>,name:&str)->io::Result<View<'a>>{value.get(name).ok_or_else(invalid)}
fn number(value:View<'_>,name:&str)->io::Result<u64>{field(value,name)?.unsigned().ok_or_else(invalid)}

/// The panes a discovery looks at. A changed query starts a new scan, so it changes only when a pane's foreground
/// members did (`generation`) or it printed (`output`, its screen's version), as upstream native mux.rs
/// discovers a terminal again after a read (`refresh`): an idle agent is not verified anew every sample since
/// rescanning every pane's programs each sample costs CPU in proportion to the number of panes.
pub(crate) fn panes(native:&crate::native::Native,accept:impl Fn(&api::MuxProgram)->bool)->Vec<u8> {
    value::list(native.panes.iter().filter(|(_,pane)|pane.ended.is_none()).filter_map(|(&id,pane)|{
        let owner=pane.pid()?;
        let pids=pane.programs.iter().filter(|program|accept(program)).map(|program|value::unsigned(program.pid.into())).collect::<Vec<_>>();
        // A pane running none of the harness's programs gives a scan nothing to read: its output starts none.
        let output=if pids.is_empty(){0}else{pane.term.version()};
        Some(value::map(vec![("pane",value::unsigned(id.into())),("owner",value::unsigned(owner.into())),
            ("output",value::unsigned(output)),("generation",value::unsigned(pane.generation)),("pids",value::list(pids))]))
    }).collect()).encoded()
}

/// A query (a map whose `panes` are `panes`' encoding) as it stands without its panes' output versions: what a paced
/// worker compares to tell a pane that only printed from one whose programs changed (`worker::PAUSE`). A query of
/// another shape is its own.
pub(crate) fn quiet(query:&[u8])->Vec<u8> {
    use messages::api::SystemKind as Kind;
    let key=|node:&messages::api::SystemNode,name:&str|node.kind==Kind::STRING&&node.text.as_deref()==Some(name);
    let Ok(mut outer)=value::read(query) else {return query.to_vec()};
    for at in 1..outer.nodes.len() {
        if !key(&outer.nodes[at-1],"panes")||outer.nodes[at].kind!=Kind::BYTES {continue}
        let Some(Ok(mut panes))=outer.nodes[at].data.as_deref().map(value::read) else {continue};
        for at in 1..panes.nodes.len() {
            if key(&panes.nodes[at-1],"output")&&panes.nodes[at].kind==Kind::UNSIGNED {panes.nodes[at].number=Some(0);}
        }
        outer.nodes[at].data=Some(panes.encoded());
    }
    outer.encoded()
}

/// Terminals a completed discovery looked at, including its empty results. Their sample numbers can grow while the
/// first topology waits; a reused pane or changed owner must be looked at again. Parsed once per completion.
#[derive(Default)]
pub(crate) struct Scanned(BTreeMap<u16,(u32,u64)>);
impl Scanned {
    pub fn observe(&mut self,panes:&[u8])->io::Result<()> {
        let panes=value::read(panes)?;
        self.0=value::view(&panes).array().ok_or_else(invalid)?.map(|row|{
            Ok((number(row,"pane")?.try_into().map_err(|_|invalid())?,(number(row,"owner")?.try_into().map_err(|_|invalid())?,number(row,"generation")?)))
        }).collect::<io::Result<_>>()?;Ok(())
    }
    pub fn contains(&self,pane:u16,owner:u32,generation:u64)->bool{self.0.get(&pane)==Some(&(owner,generation))}
}

#[cfg(test)]
mod bound_tests {
    use super::*;

    #[test]
    fn completed_empty_discovery_names_the_current_pane_not_a_reused_one() {
        let panes=value::list(vec![value::map(vec![("pane",value::unsigned(7)),("owner",value::unsigned(9)),("generation",value::unsigned(2)),("pids",value::list(Vec::new()))])]).encoded();
        let mut scanned=Scanned::default();
        assert!(!scanned.contains(7,9,2),"an unfinished query has not looked at a terminal");
        scanned.observe(&panes).unwrap();
        assert!(scanned.contains(7,9,2),"a complete scan with no agent still releases its topology");
        assert!(!scanned.contains(8,9,2));
        assert!(!scanned.contains(7,10,2));
        assert!(!scanned.contains(7,9,3));
    }

    /// A discovery's query (a changed one starts a scan) stays the same while nothing happens in a pane, so an idle agent
    /// is not verified anew every sample; it changes when a pane running the harness's program prints or a pane's
    /// foreground members change. Output in a pane running none of them starts no scan: there is nothing in it to read.
    #[test]
    fn the_query_changes_only_when_a_pane_prints_or_its_programs_change() {
        let mut native=crate::native::Native::new(false,&crate::tape::Tape::default()).unwrap();
        let mut pane=crate::native::Pane::showing(term::Term::new(term::Config{cols:20,rows:4,..Default::default()}));
        pane.identity=Some(api::SshProcess{pid:4242,executable:"/bin/bash".into(),seconds:1,microseconds:0});
        native.panes.insert(3,pane);
        let query=|native:&crate::native::Native|panes(native,|program|program.name=="codex");
        let idle=query(&native);
        assert_eq!(query(&native),idle,"asked again with nothing printed: nothing new (no sample number in it)");
        let _=native.panes.get_mut(&3).unwrap().term.feed(b"$ ls");
        assert_eq!(query(&native),idle,"a shell's output asks nothing");
        native.panes.get_mut(&3).unwrap().programs_observed(vec![api::MuxProgram{pid:4243,name:"codex".into(),..Default::default()}]);
        let started=query(&native);
        assert_ne!(started,idle,"a changed foreground asks again");
        let _=native.panes.get_mut(&3).unwrap().term.feed(b"thinking...");
        let printed=query(&native);
        assert_ne!(printed,started,"the agent's output asks again");
        assert_eq!(query(&native),printed);
    }

    /// A paced worker (worker::PAUSE, BURST): a pane's prints start one scan a second, the rest wait for the second to
    /// end; a changed foreground program scans in the same pass. The time is the pass's, as a replay has it.
    #[test]
    fn a_paced_worker_scans_a_printing_pane_once_a_pause_and_a_new_program_at_once() {
        use std::sync::{Arc,atomic::AtomicUsize};
        let mut native=crate::native::Native::new(false,&crate::tape::Tape::default()).unwrap();
        let mut pane=crate::native::Pane::showing(term::Term::new(term::Config{cols:20,rows:4,..Default::default()}));
        pane.identity=Some(api::SshProcess{pid:4242,executable:"/bin/bash".into(),seconds:1,microseconds:0});
        native.panes.insert(3,pane);
        native.panes.get_mut(&3).unwrap().programs_observed(vec![api::MuxProgram{pid:4243,name:"claude".into(),..Default::default()}]);
        let mut worker=worker::Worker::paced(crate::tape::Tape::default(),"test/paced".into());
        let scans=Arc::new(AtomicUsize::new(0));
        // One pass at `now`; until its scan came back when `finish`.
        let pass=|worker:&mut worker::Worker,native:&crate::native::Native,now:u64,finish:bool| {
            for _ in 0..2000 {
                worker.at(now);
                let counted=scans.clone();
                let query=||value::map(vec![("panes",value::bytes(&panes(native,|_|true)))]).encoded();
                let done=worker.step_with(query,move|_,_|{counted.fetch_add(1,Ordering::SeqCst);Ok(Vec::new())}).unwrap();
                if done.is_some()||!finish {return}
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("the scan did not come back");
        };
        pass(&mut worker,&native,0,true);
        let _=native.panes.get_mut(&3).unwrap().term.feed(b"working...");
        pass(&mut worker,&native,10,true);
        assert_eq!(scans.load(Ordering::SeqCst),2,"the first print is looked at at once");
        for print in 0..50u64 {
            let _=native.panes.get_mut(&3).unwrap().term.feed(b"working...");
            pass(&mut worker,&native,20+print*10,false);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!((scans.load(Ordering::SeqCst),worker.deadline()),(2,Some(10+worker::PAUSE)),"the next waits a second from the first");
        pass(&mut worker,&native,10+worker::PAUSE,true);
        assert_eq!((scans.load(Ordering::SeqCst),worker.deadline()),(3,None),"the last print is looked at");
        native.panes.get_mut(&3).unwrap().programs_observed(vec![api::MuxProgram{pid:4244,name:"claude".into(),..Default::default()}]);
        pass(&mut worker,&native,20+worker::PAUSE,true);
        assert_eq!(scans.load(Ordering::SeqCst),4,"a new program is looked at in the same pass");
    }
}

/// Empty environment selection preserves the existing Codex raw record exactly. The owner records its query
/// parameters alongside the completion; names are selected OS inputs, never a stored permission decision.
pub(crate) fn scan(input:&[u8],names:&[&str],stop:&AtomicBool)->io::Result<Vec<u8>> {
    let input=value::read(input)?;let mut rows=Vec::new();let uid=process::uid();
    'panes: for pane in value::view(&input).array().ok_or_else(invalid)? {
        let owner:u32=number(pane,"owner")?.try_into().map_err(|_|invalid())?;
        for pid in field(pane,"pids")?.array().ok_or_else(invalid)? {
            if stop.load(Ordering::Acquire){break 'panes}
            let pid:u32=pid.unsigned().ok_or_else(invalid)?.try_into().map_err(|_|invalid())?;
            let facts=(||{
                let owner=process::raw(owner)?;let before=process::raw(pid)?;
                let mut chain=Vec::new();
                let _verified=process::descendant_with(&before.process,&owner.process,uid,|pid|{
                    let fact=process::raw(pid);
                    chain.push(match &fact {Ok(fact)=>value::map(vec![("pid",value::unsigned(pid.into())),("fact",value::bytes(&process::encode(fact)))]),Err(error)=>value::map(vec![("pid",value::unsigned(pid.into())),("error",value::bytes(&value::error(error)))])});fact
                });
                let arguments=process::arguments(&before.process)?;
                let directory=process::directory(&before.process)?;
                let environment=if names.is_empty(){None}else{Some(process::environment(&before.process,names)?)};
                let after=process::raw(pid)?;let owner_after=process::raw(owner.process.pid)?;
                let mut fields=vec![("owner",value::bytes(&process::encode(&owner))),("before",value::bytes(&process::encode(&before))),
                    ("after",value::bytes(&process::encode(&after))),("owner_after",value::bytes(&process::encode(&owner_after))),
                    ("chain",value::list(chain)),("arguments",value::list(arguments.iter().map(|argument|value::text(argument)).collect())),
                    ("directory",value::bytes(directory.as_os_str().as_encoded_bytes()))];
                if let Some(environment)=environment {
                    fields.push(("environment",value::map(environment.iter().map(|(name,text)|(name.as_str(),value::text(text))).collect())));
                }
                Ok(value::map(fields))
            })();
            rows.push(value::map(vec![("pane",value::unsigned(number(pane,"pane")?)),("pid",value::unsigned(pid.into())),
                ("facts",match facts {Ok(facts)=>facts,Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
        }
    }
    Ok(value::map(vec![("uid",value::unsigned(uid.into())),("rows",value::list(rows))]).encoded())
}

/// Reapply the full identity, account, foreground and ancestry checks to the captured raw observations.
pub(crate) fn found(bytes:&[u8],input:&[u8],names:&[&str],identify:impl Fn(&api::SshProcess)->bool,accept:impl Fn(&[String])->bool)->io::Result<Vec<Found>> {
    let bytes=value::read(bytes)?;let root=value::view(&bytes);let input=value::read(input)?;
    let uid:u32=number(root,"uid")?.try_into().map_err(|_|invalid())?;let mut found=Vec::new();
    for row in field(root,"rows")?.array().ok_or_else(invalid)? {
        let facts=field(row,"facts")?;
        if facts.get("error").is_some(){continue}
        let sample=|name|process::decode(field(facts,name)?.bytes().ok_or_else(invalid)?);
        let owner:Snapshot=sample("owner")?;let process=sample("before")?;
        let expected=value::view(&input).array().ok_or_else(invalid)?.find(|pane|pane.get("pane").and_then(View::unsigned)==row.get("pane").and_then(View::unsigned)).ok_or_else(invalid)?;
        if number(expected,"owner")?!=u64::from(owner.process.pid)||number(row,"pid")?!=u64::from(process.process.pid)
            ||!field(expected,"pids")?.array().ok_or_else(invalid)?.any(|pid|pid.unsigned()==Some(u64::from(process.process.pid))){return Err(invalid())}
        if process!=sample("after")?||owner!=sample("owner_after")?||process.uid!=uid||owner.uid!=uid
            ||process.tty==0||process.tty!=owner.tty||process.group!=owner.foreground {continue}
        let mut chain=field(facts,"chain")?.array().ok_or_else(invalid)?.collect::<VecDeque<_>>();let mut snapshots=Vec::new();
        let verified=process::descendant_with(&process.process,&owner.process,uid,|pid|{
            let row=chain.pop_front().ok_or_else(invalid)?;
            if number(row,"pid")?!=u64::from(pid){return Err(invalid())}
            if let Some(error)=row.get("error").and_then(View::bytes){return Err(value::failure(error)?)}
            let snapshot=process::decode(field(row,"fact")?.bytes().ok_or_else(invalid)?)?;
            if !snapshots.contains(&snapshot){snapshots.push(snapshot.clone());}Ok(snapshot)
        });
        if !matches!(verified,Ok(true))||!chain.is_empty(){continue}
        if !identify(&process.process){continue}
        let arguments=field(facts,"arguments")?.array().ok_or_else(invalid)?.map(|argument|argument.string().map(str::to_owned).ok_or_else(invalid)).collect::<io::Result<Vec<_>>>()?;
        if !accept(&arguments){continue}
        let directory=PathBuf::from(std::ffi::OsString::from_vec(field(facts,"directory")?.bytes().ok_or_else(invalid)?.into()));
        if !directory.is_absolute(){return Err(invalid())}
        let mut environment=BTreeMap::new();
        if !names.is_empty(){
            let observed=field(facts,"environment")?;
            for &name in names {
                if let Some(text)=observed.get(name){environment.insert(name.into(),text.string().ok_or_else(invalid)?.into());}
            }
        }
        found.push(Found{pane:number(row,"pane")?.try_into().map_err(|_|invalid())?,owner:owner.process,process:process.process,arguments,directory,environment,chain:snapshots});
    }
    Ok(found)
}

/// Recheck known identities on the same bounded worker as discovery, including background processes.
pub(crate) fn observe(expected:&[u8])->io::Result<Vec<u8>> {
    let input=value::read(expected)?;let mut rows=Vec::new();
    for expected in value::view(&input).array().ok_or_else(invalid)? {
        let expected=expected.bytes().ok_or_else(invalid)?;
        let identity=api::SshProcess::decode(expected).ok_or_else(invalid)?;
        rows.push(value::map(vec![("expected",value::bytes(expected)),("value",match process::raw(identity.pid){
            Ok(process)=>value::bytes(&process::encode(&process)),Err(error)=>value::map(vec![("error",value::bytes(&value::error(&error)))])})]));
    }
    Ok(value::list(rows).encoded())
}

/// A missed foreground sample is not an exit: only absence or a different full identity retires a binding.
pub(crate) fn ended(expected:&[u8],observed:&[u8])->io::Result<Vec<api::SshProcess>> {
    let input=value::read(expected)?;let output=value::read(observed)?;
    let expected=value::view(&input).array().ok_or_else(invalid)?.collect::<Vec<_>>();
    let observed=value::view(&output).array().ok_or_else(invalid)?.collect::<Vec<_>>();
    if expected.len()!=observed.len(){return Err(invalid())}
    let mut ended=Vec::new();
    for (expected,row) in expected.into_iter().zip(observed) {
        let expected=expected.bytes().ok_or_else(invalid)?;
        if field(row,"expected")?.bytes()!=Some(expected){return Err(invalid())}
        let identity=api::SshProcess::decode(expected).ok_or_else(invalid)?;
        let current=field(row,"value")?;
        let gone=if let Some(error)=current.get("error").and_then(View::bytes){value::failure(error)?.kind()==io::ErrorKind::NotFound}
            else{process::decode(current.bytes().ok_or_else(invalid)?)?.process!=identity};
        if gone{ended.push(identity)}
    }
    Ok(ended)
}
