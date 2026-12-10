//! One ordinary helper's observed reactor passes. Inputs drive real parts; every output retains its source record; what
//! its parts kept on its tape (tape.rs) is handed back to them.
use captures::{Event,Expected,Reader};
use captures::trace::Record;
use helper::{record::Pass,surface::{Peer,Reactor}};
use messages::api::{Envelope,Call,commands};
use std::{io::{self,Read},path::Path};

fn invalid(record:u64,why:&str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData,format!("capture record {record}: {why}")) }

pub struct Step { pub record:u64,pub pass:Pass,pub input:Vec<Envelope>,pub output:Vec<Expected> }
/// `tape`: what its parts and links kept, each row with the pass it was drained after; `taped`: the recorder kept a tape
/// (older captures did not: their host I/O is not there to replay).
/// `cut`: its helper was killed while it ran (a test ending it): the capture ends at the cut, its last pass (which may
/// hold only part of what it did) left out, and it has no stop.
pub struct Capture { pub peer:Peer,pub stream:String,pub steps:Vec<Step>,pub tape:Vec<(usize,Record)>,pub taped:bool,pub cut:bool }

impl Capture {
    pub fn read(input:impl Read) -> io::Result<Self> {
        let mut reader = Reader::new(input,captures::LIMIT)?;
        let (mut peer,mut steps,mut closed) = (None,Vec::<Step>::new(),std::collections::BTreeSet::new());
        let (mut sections,mut tape,mut cut) = (std::collections::BTreeSet::new(),Vec::new(),false);
        for _ in 0.. {
            let expected = match reader.expected() {
                Ok(expected) => expected,
                Err(error) if captures::trace::cut(&error) => { cut = true; None }
                Err(error) => return Err(error),
            };
            let Some(expected) = expected else { break };
            let row = &expected.entry;
            match (row.stream.as_str(),&row.event) {
                ("reactor",Event::Open(open)) if open.kind==captures::Kind::BYTES => {},
                (stream,Event::Open(open)) if open.kind==captures::Kind::FRAMES && peer.is_none() => {
                    peer = Some(match stream { "app"=>Peer::App,"ssh"=>Peer::Ssh,"udp"=>Peer::Udp,"journal"=>Peer::Journal,_=>return Err(invalid(expected.record,"unknown reactor peer")) });
                }
                ("reactor",Event::Read(bytes,_)) => {
                    if steps.last().is_some_and(|s|s.pass.stop) { return Err(invalid(expected.record,"pass after reactor stop")) }
                    let pass = Pass::decode(bytes).map_err(|e|invalid(expected.record,&e.to_string()))?;
                    if pass.now.checked_mul(1_000_000)!=Some(row.clock) { return Err(invalid(expected.record,"pass and capture clocks differ")) }
                    steps.push(Step { record:expected.record,pass,input:Vec::new(),output:Vec::new() });
                }
                (_,Event::Read(bytes,_)) => {
                    let step = steps.last_mut().ok_or_else(||invalid(expected.record,"input before first reactor pass"))?;
                    let mut bytes = bytes.clone();
                    let input = helper::surface::bounded(&mut bytes, peer.map_or(helper::surface::LIMIT, Peer::limit))?;
                    if !bytes.is_empty() || step.pass.stop { return Err(invalid(expected.record,"invalid reactor input")) }
                    step.input.extend(input);
                }
                (_,Event::Write(..)) => steps.last_mut().ok_or_else(||invalid(expected.record,"output before first reactor pass"))?.output.push(expected),
                (stream,Event::Open(open)) if open.kind==captures::Kind::RECORDS => { sections.insert(stream.to_string()); }
                (stream,Event::Record(op,args,output)) => tape.push((steps.len().saturating_sub(1),Record { section:stream.into(),clock:row.clock,op:op.clone(),
                    args:args.clone(),sequence:tape.len() as u64,output:output.clone(),error:row.error.map(|code|i32::from(code.0)) })),
                (stream,Event::Close) => { closed.insert(stream.to_string()); }
                _ => return Err(invalid(expected.record,"not a reactor observation")),
            }
        }
        let peer = peer.ok_or_else(||invalid(0,"missing reactor peer"))?;
        let stream = match peer { Peer::App=>"app",Peer::Ssh=>"ssh",Peer::Udp=>"udp",Peer::Journal=>"journal" }.to_string();
        let taped = sections.contains(helper::record::TAPE);
        if cut {
            // The pass the kill cut may hold only part of its outputs and tape: the passes before it are whole.
            let whole = steps.len().saturating_sub(1);
            steps.truncate(whole);tape.retain(|(pass,_)|*pass<whole);
            return Ok(Self { peer,stream,steps,tape,taped,cut })
        }
        if !steps.last().is_some_and(|s|s.pass.stop) || closed != sections.into_iter().chain(["reactor".to_string(),stream.clone()]).collect() {
            return Err(invalid(steps.last().map_or(0,|s|s.record),"reactor has no complete stop"))
        }
        Ok(Self { peer,stream,steps,tape,taped,cut })
    }
}

/// Whether the capture is the iPhone's linked helper's: an app helper with a tape and no `native/account` (local helpers
/// always record their account paths when constructing their parts). It replays on the parent build
/// (`replay-parent-worker`, features `parent`); every other capture on the local build (features `local`).
pub fn linked(capture:&Capture) -> bool {
    capture.peer==Peer::App && capture.taped && !capture.tape.iter().any(|(_,row)|row.section=="native/account")
}

/// Refuse host effects whose input boundary this capture does not hold: SSH/bootstrap (ssh.open, a host's route) unless
/// its recorder kept the ssh part's (`ssh/...` sections: older captures did not), UDP servers (udp.open) unless it kept a
/// tape. It must never fall back to live I/O.
pub fn supported(capture:&Capture) -> io::Result<()> {
    let ssh = capture.tape.iter().any(|(_,row)|row.section.starts_with("ssh/"));
    for step in &capture.steps {
        for item in &step.input {
            if let Envelope::Call(call) = item &&
                ((((call.part,call.command)==(commands::SshOpen::PART,commands::SshOpen::ID) || call.route != 0) && !ssh) ||
                 ((call.part,call.command)==(commands::UdpOpen::PART,commands::UdpOpen::ID) && !capture.taped)) {
                return Err(io::Error::new(io::ErrorKind::Unsupported,format!("capture record {}: SSH/bootstrap I/O is not captured for this reactor",step.record)))
            }
        }
    }
    Ok(())
}

/// Readiness for what the reactor lists now, each descriptor by its own stream (spec mosh.md:24-25: order only within a
/// stream), never by another's timing: a recorded link's input or socket is readable once its link's next row is a
/// receive whose pass has come, its output writable while it has something to write (the link's write row says what
/// went); a live descriptor is polled; any other recorded resource is read by its owner from its own rows, whatever
/// readiness says, and is listed not ready.
fn readiness(tape: &helper::tape::Tape, listed: &[(helper::io::Descriptor, bool, bool)]) -> Vec<(bool, bool)> {
    let live: Vec<_> = listed.iter().map(|(descriptor, read, write)| match descriptor {
        helper::io::Descriptor::Live(fd) => (*fd, *read, *write),
        helper::io::Descriptor::Recorded { .. } => (-1, false, false),
    }).collect();
    let polled = if live.iter().any(|entry| entry.0 >= 0 && (entry.1 || entry.2)) { helper::io::wait_on(&live, Some(0)) } else { vec![(false, false); listed.len()] };
    listed.iter().zip(polled).map(|((descriptor, read, write), polled)| match descriptor {
        helper::io::Descriptor::Live(_) => polled,
        helper::io::Descriptor::Recorded { section, .. } => match section.rsplit_once('/') {
            Some((link, "input" | "socket")) => (*read && tape.due(link, "receive"), false),
            Some((_, "output")) => (false, *write),
            _ => (false, false),
        },
    }).collect()
}

/// What a replayed link delivered differs from what the recorded one did: a divergence naming the pass.
fn differs(step:&Step,what:&str) -> io::Error { invalid(step.record,&format!("invalid file capture: record {} on link: {what} differs from the recording",step.record)) }

/// `files`: the files part's own capture file beside it, from helpers before the tape went into the reactor's capture
/// (the udp-13 corpus); this bridge goes once the replay baseline is past it.
/// Its result: passes, inputs, outputs, and whether UDP ran (true: the reactor's UDP link was replayed on its recorded
/// datagrams, every one it wrote the same; none: it carried no UDP; false: its UDP was not recorded, only its frames).
pub fn replay(capture:Capture,files:Option<&Path>,scratch:&Path) -> io::Result<(u64,u64,u64,Option<bool>)> {
    replay_on(capture,files,scratch,None)
}

/// Optional harness carriage, with the original captured peer, tape, clocks, budgets and exact oracle unchanged.
pub fn replay_on(capture:Capture,files:Option<&Path>,scratch:&Path,carrier:Option<crate::carrier::Carrier>) -> io::Result<(u64,u64,u64,Option<bool>)> {
    supported(&capture)?;
    let mut harness=carrier.map(crate::carrier::Harness::new).transpose()?;
    // A UDP server's own link runs again on its recorded datagrams when its recorder kept them; another reactor's link
    // is its frames, and its link rows are left.
    let driven = capture.peer==Peer::Udp && capture.taped;
    // This is the sole raw crypto input projection. It does not consume any tape row or restore policy.
    #[cfg(feature = "local")]
    let seed=if driven{
        let keys=capture.tape.iter().filter(|(_,row)|row.section=="link.server"&&row.op=="key").collect::<Vec<_>>();
        let [(pass,row)]=keys.as_slice()else{return Err(io::Error::new(io::ErrorKind::Unsupported,"UDP startup requires exactly one key input"))};
        if *pass!=0||row.error.is_some()||capture.tape.iter().any(|(_,receive)|receive.section=="link"&&receive.op=="receive"&&receive.sequence<row.sequence){return Err(invalid(row.sequence,"UDP key is not a successful startup input"))}
        let args=messages::value::read(&row.args)?;
        if !messages::value::view(&args).is_null(){return Err(invalid(row.sequence,"UDP startup key arguments differ"))}
        let value=messages::value::read(&row.output)?;
        Some(helper::udp::key::Key(messages::value::view(&value).get("key").and_then(messages::value::View::bytes).and_then(|key|key.try_into().ok()).ok_or_else(||invalid(row.sequence,"invalid UDP startup key"))?))
    }else{None};
    let (rows,own): (Vec<_>,Vec<_>) = capture.tape.into_iter().filter(|(_,row)|driven || !helper::tape::linked(&row.section))
        .partition(|(_,row)|helper::parts::files::source::owns(&row.section));
    let rows = match files { Some(path) => helper::tape::read(path)?, None => rows.into_iter().map(|(_,row)|row).collect() };
    let files = crate::source::Files::replay(rows,scratch,false)?;
    let tape = helper::tape::Tape::replay(own);
    #[cfg(feature = "local")]
    let startup=helper::parts::Startup::new(tape.clone());
    #[cfg(feature = "local")]
    let mut link:Option<Box<dyn helper::surface::Link>>=seed.map(|key|helper::cli::replayed(&tape,&startup.inputs(),key).map(|link|Box::new(link) as Box<dyn helper::surface::Link>)).transpose()?;
    #[cfg(not(feature = "local"))]
    let mut link:Option<Box<dyn helper::surface::Link>>=None;
    #[cfg(feature = "local")]
    let mut factory=helper::parts::factory_on(helper::ssh::Provider::default(),capture.peer,std::sync::Arc::new(files.clone()),tape.clone(),std::sync::Arc::new(helper::parts::git::source::Native),startup)?;
    #[cfg(not(feature = "local"))]
    let mut factory=helper::parts::factory({
        #[cfg(feature = "parent")] { ssh::provider() }
        #[cfg(not(feature = "parent"))] { helper::ssh::Provider::default() }
    },capture.peer,std::sync::Arc::new(files.clone()),tape.clone())?;
    let mut reactor=Reactor::new(factory()?,capture.peer);
    let (mut passes,mut inputs,mut outputs,mut now) = (0,0,0,0);
    let mut closing=None;
    let mut closed=false;
    let mut buffered=None;
    let mut streams=crate::oracle::Streams::new(&capture.stream,capture.steps.iter().flat_map(|step|&step.output))?;
    for (index,step) in capture.steps.iter().enumerate() {
        tape.pass(index);
        now = step.pass.now;
        let first=step.pass.closing.is_some()&&closing!=step.pass.closing;
        let held=if step.pass.closing.is_none()&&!step.pass.stop {buffered.take()}else{None};
        let receive=held.is_none()&&(step.pass.closing.is_none()||first)
            &&!(step.pass.stop&&step.pass.linked.is_empty())
            &&!(step.pass.closing==Some(helper::parts::Close::End)&&step.pass.linked.is_empty());
        let input = match &mut link {
            Some(link) if receive => {
                let timing = reactor.network(link.rto(),link.report());
                link.timing(&timing);
                let got = link.receive(now,&step.pass.linked).map_err(|e|invalid(step.record,&e.to_string()))?;
                let ended=step.pass.stop||step.pass.closing==Some(helper::parts::Close::End);
                if got.is_none()!=ended {return Err(differs(step,"its end"))}
                if link.restarted() != step.pass.restart { return Err(differs(step,"a restart")) }
                // Taken only to clear it, as live: whether the parts start again is the recorded pass's (below).
                let _ = link.authorized_restart();
                if (link.rto(),link.report()) != (step.pass.rto,step.pass.link.clone()) { return Err(differs(step,"its report")) }
                if !step.pass.stop && step.pass.closing.is_none() && helper::surface::Class::ALL.map(|class|link.budget(now,class)) != step.pass.room { return Err(differs(step,"its room")) }
                if !step.pass.stop && step.pass.closing.is_none() && link.busy().into_iter().collect::<Vec<_>>() != step.pass.busy { return Err(differs(step,"its busy streams")) }
                let got = got.unwrap_or_default();
                if got != step.input { return Err(differs(step,"what came")) }
                got
            }
            _ => held.clone().unwrap_or_else(||step.input.clone()),
        };
        if input!=step.input {return Err(differs(step,"its buffered input"))}
        // A takeover SSH discovery authorized starts the parts again before the step, as live (surface.rs `pass`), where
        // the capture recorded one. The recorded pass decides, not the replayed link: its authorization (udp/way.rs
        // `authorize`, from the live server's discovery) does not come out as it did live. A capture made before the
        // field has none, and its parts never start again: as every replay did before it. The epoch it took over onto is
        // the recorded one too (`authorized_at`; none in a capture made before it, whose grant reset as recorded).
        if step.pass.authorized_restart { reactor.restarted(step.pass.authorized_at); }
        let input=if let Some(harness)=&mut harness{harness.carry(0,input)?}else{input};
        reactor.network(step.pass.rto,step.pass.link.clone());
        let actual=if let Some(reason)=step.pass.closing {
            if first {
                if reason==helper::parts::Close::Reset {buffered=Some(input.clone());}
                closing=Some(reason);
            } else if !input.is_empty()||!step.pass.linked.is_empty()||step.pass.restart {
                return Err(invalid(step.record,"a continuing close admits no input"))
            }
            let ready=if first {Vec::new()} else {readiness(&tape,&reactor.descriptors())};
            let (done,output)=reactor.close(reason,now,&ready).map_err(|e|invalid(step.record,&e.to_string()))?;
            closed=done;
            output
        }else if step.pass.stop {
            if closing==Some(helper::parts::Close::End)&&!closed {
                let (phase,pending)=reactor.progress().expect("an End close is running");
                return Err(invalid(step.record,&format!("the recorded stop comes while replay cleanup is still running ({phase}, pending parts {pending:?})")))
            }
            if closing!=Some(helper::parts::Close::End) {
                let (done,mut output)=reactor.close(helper::parts::Close::End,now,&[]).map_err(|e|invalid(step.record,&e.to_string()))?;
                if !done{return Err(invalid(step.record,"terminal pass precedes physical cleanup"))}
                output.extend(reactor.end(now));output
            }else{reactor.end(now)}
        }else{
            let ready=readiness(&tape,&reactor.descriptors());
            reactor.busy(step.pass.busy.iter().cloned().collect());
            // A step that ended live serving fails here the same way; one that did not, does not.
            match reactor.step(now,input,&ready,|class|step.pass.room[class as usize]) {
                Err(error) if step.pass.failed==Some(error.to_string()) => Vec::new(),
                Err(error) => return Err(invalid(step.record,&error.to_string())),
                Ok(_) if step.pass.failed.is_some() => return Err(invalid(step.record,"the recorded step failed, the replayed one did not")),
                Ok(output) => output,
            }
        };
        let actual=if let Some(harness)=&mut harness{harness.carry(1,actual)?}else{actual};
        if let Err(error) = streams.observe(step.pass.now,&actual) {
            // What this replay answered at the differing step (decoded as the capture text shows it), beside the System
            // diagnostics.
            if let Some(directory) = std::env::var_os("DISPATCH_REPLAY_DIAGNOSTICS") {
                std::fs::create_dir_all(&directory)?;
                let text: Vec<String> = actual.iter().map(|item| match item {
                    Envelope::Notify(n) => format!("notify {:?}",messages::api::Notify::read(n.part,n.notify,&n.data)),
                    Envelope::Call(c) => format!("call {} {:?}",c.call,messages::api::Command::read(c.part,c.command,&c.params)),
                    other => format!("{other:?}"),
                }).collect();
                std::fs::write(Path::new(&directory).join("actual.txt"),text.join("\n"))?;
            }
            return Err(error)
        }
        passes+=1;inputs+=step.input.len() as u64;outputs+=actual.len() as u64;
        // What it sent goes out on the replayed link: every datagram it writes must be the recorded one.
        if step.pass.closing!=Some(helper::parts::Close::Reset)&&step.pass.failed.is_none()
            &&let Some(link)=&mut link {
                link.send(now,actual).map_err(|e|invalid(step.record,&e.to_string()))?;
            }
        if step.pass.closing==Some(helper::parts::Close::Reset)&&closed {
            reactor.reset(now,&mut factory)?;
            closing=None;closed=false;
        }
    }
    streams.finish()?;
    let udp = match &mut link { Some(link) => { link.end(now); Some(true) }, None => (capture.peer==Peer::Udp).then_some(false) };
    // A killed helper ends where it was killed: no close of its own, and what its parts would have taken after the cut
    // (tape rows a later pass would have read) is not there to check.
    if capture.cut { return Ok((passes,inputs,outputs,udp)) }
    reactor.finish()?;
    drop(reactor);
    drop(factory);
    files.finish()?;
    tape.finish()?;
    Ok((passes,inputs,outputs,udp))
}

#[cfg(test)]
#[path = "case.test.rs"]
mod tests;
